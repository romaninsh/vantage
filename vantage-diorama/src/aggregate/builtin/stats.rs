//! Reductions over one column of numbers, or of durations, whose totals are
//! durations.
//!
//! Each is a plain fold over a snapshot — the payoff of recomputing rather than
//! maintaining state. `Max` and `Min` in particular need no special handling
//! for a removed extreme, which is the case incremental aggregation cannot
//! express without either an invertible fold or a fallback rebuild.

use ciborium::Value as CborValue;
use vantage_table::table::RollupOp;
use vantage_types::temporal::{TAG_DURATION, as_duration};
use vantage_vista::VistaMetadata;

use crate::aggregate::aggregation::{Aggregation, Reads, Rows};
use crate::aggregate::cmp;
use crate::duration::{is_duration, unreadable};

/// `fold` over the numbers of `column`, skipping rows where it is absent or
/// non-numeric. `None` for a column of durations, which [`length_total`]
/// totals: one declared so, or one with a cell that carries a duration,
/// whatever it is declared as.
fn fold_numbers<T>(
    rows: &Rows,
    column: &str,
    schema: &VistaMetadata,
    start: T,
    fold: impl Fn(T, f64) -> T,
) -> Option<T> {
    if is_duration(schema.columns.get(column)) {
        return None;
    }
    let mut total = start;
    for record in rows.values() {
        let Some(cell) = cmp::column(record, column, schema) else {
            continue;
        };
        match cmp::as_f64(cell) {
            Some(value) => total = fold(total, value),
            None if matches!(cell, CborValue::Tag(TAG_DURATION, _))
                || matches!(cell, CborValue::Tag(..)) && as_duration(cell).is_some() =>
            {
                return None;
            }
            None => {}
        }
    }
    Some(total)
}

/// `op` over the durations of `column`.
///
/// [`Aggregation::compute`] can't fail, so a total that can't be told (a cell
/// that isn't a duration, a sum past the longest one) is an [`unreadable`]
/// one.
fn length_total(op: RollupOp, rows: &Rows, column: &str, schema: &VistaMetadata) -> CborValue {
    let rows = rows.values();
    let cells = rows.filter_map(|record| cmp::column(record, column, schema));
    op.total_durations(column, cells)
        .unwrap_or_else(|e| unreadable(&e))
}

/// Represent a float as an integer when it is exactly one, so a sum over
/// integer columns reads as an integer rather than `42.0`.
fn number(value: f64) -> CborValue {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        CborValue::Integer((value as i64).into())
    } else {
        CborValue::Float(value)
    }
}

macro_rules! column_aggregation {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        pub struct $name {
            column: String,
        }

        impl $name {
            pub fn of(column: impl Into<String>) -> Self {
                Self {
                    column: column.into(),
                }
            }

            fn column_reads(&self) -> Reads {
                Reads::Columns(vec![self.column.clone()])
            }
        }
    };
}

column_aggregation!(
    Sum,
    "Sum of a column of numbers or durations. Empty input sums to zero."
);
column_aggregation!(
    Avg,
    "Mean of a column of numbers or durations. Null when no row carries one."
);
column_aggregation!(
    Max,
    "Largest value of a column of numbers or durations. Null when no row carries one."
);
column_aggregation!(
    Min,
    "Smallest value of a column of numbers or durations. Null when no row carries one."
);
column_aggregation!(
    Distinct,
    "Number of distinct values in a column, compared by their CBOR representation."
);

impl Aggregation for Sum {
    type Output = CborValue;

    fn reads(&self) -> Reads {
        self.column_reads()
    }

    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> CborValue {
        match fold_numbers(rows, &self.column, schema, 0.0, |sum, value| sum + value) {
            Some(sum) => number(sum),
            None => length_total(RollupOp::Sum, rows, &self.column, schema),
        }
    }
}

impl Aggregation for Avg {
    type Output = CborValue;

    fn reads(&self) -> Reads {
        self.column_reads()
    }

    /// A mean duration is cut to the nanosecond.
    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> CborValue {
        let add = |(sum, count), value| (sum + value, count + 1);
        match fold_numbers(rows, &self.column, schema, (0.0, 0usize), add) {
            Some((_, 0)) => CborValue::Null,
            Some((sum, count)) => CborValue::Float(sum / count as f64),
            None => length_total(RollupOp::Avg, rows, &self.column, schema),
        }
    }
}

impl Aggregation for Max {
    type Output = CborValue;

    fn reads(&self) -> Reads {
        self.column_reads()
    }

    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> CborValue {
        let larger = |kept: Option<f64>, value| match kept {
            Some(max) if value > max => Some(value),
            None => Some(value),
            kept => kept,
        };
        match fold_numbers(rows, &self.column, schema, None, larger) {
            Some(max) => max.map_or(CborValue::Null, number),
            None => length_total(RollupOp::Max, rows, &self.column, schema),
        }
    }
}

impl Aggregation for Min {
    type Output = CborValue;

    fn reads(&self) -> Reads {
        self.column_reads()
    }

    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> CborValue {
        let smaller = |kept: Option<f64>, value| match kept {
            Some(min) if value < min => Some(value),
            None => Some(value),
            kept => kept,
        };
        match fold_numbers(rows, &self.column, schema, None, smaller) {
            Some(min) => min.map_or(CborValue::Null, number),
            None => length_total(RollupOp::Min, rows, &self.column, schema),
        }
    }
}

impl Aggregation for Distinct {
    type Output = CborValue;

    fn reads(&self) -> Reads {
        self.column_reads()
    }

    fn compute(&self, rows: &Rows, schema: &VistaMetadata) -> CborValue {
        let mut seen: Vec<&CborValue> = Vec::new();
        for record in rows.values() {
            if let Some(value) = cmp::column(record, &self.column, schema)
                && !seen.contains(&value)
            {
                seen.push(value);
            }
        }
        CborValue::Integer((seen.len() as i64).into())
    }
}
