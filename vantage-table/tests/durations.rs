//! `RollupOp::total_durations`: totals over the cells of a duration column.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_table::table::RollupOp;
use vantage_types::temporal::duration;

fn minutes(n: i64) -> CborValue {
    duration(&TimeDelta::minutes(n))
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

/// `[seconds, nanos]`, as serde writes a struct's `TimeDelta`.
fn pair(seconds: i64) -> CborValue {
    CborValue::Array(vec![seconds.into(), 0.into()])
}

#[test]
fn durations_total_to_a_duration_in_any_form_they_are_held() {
    let cells = [
        minutes(45),
        CborValue::Null,
        text("PT2H"),
        text(""),
        pair(-300),
    ];
    for (op, total) in [
        (RollupOp::Sum, minutes(160)),
        (RollupOp::Avg, duration(&TimeDelta::seconds(3200))),
        (RollupOp::Min, minutes(-5)),
        (RollupOp::Max, minutes(120)),
        (RollupOp::Count, 3.into()),
    ] {
        assert_eq!(op.total_durations("len", &cells).unwrap(), total, "{op:?}");
    }
}

#[test]
fn no_durations_sum_to_zero_and_have_no_other_total() {
    for (op, total) in [
        (RollupOp::Sum, minutes(0)),
        (RollupOp::Avg, CborValue::Null),
        (RollupOp::Min, CborValue::Null),
        (RollupOp::Max, CborValue::Null),
        (RollupOp::Count, 0.into()),
    ] {
        let cells = [CborValue::Null];
        assert_eq!(op.total_durations("len", &cells).unwrap(), total, "{op:?}");
    }
}

/// Only the total has to fit a duration, not a step on the way to it.
#[test]
fn a_total_that_cant_be_told_is_an_error_naming_the_column() {
    let max = duration(&TimeDelta::MAX);
    let refused = |cells: &[CborValue]| {
        let error = RollupOp::Sum.total_durations("len", cells).unwrap_err();
        error.message().to_string()
    };
    let long = refused(&[max.clone(), minutes(1)]);
    assert!(long.starts_with("`len`: ") && long.contains("too long"));
    let number = refused(&[minutes(1), 90.into()]);
    assert!(number.starts_with("`len`: ") && number.contains("90"));

    let back = [max.clone(), minutes(1), minutes(-1)];
    assert_eq!(RollupOp::Sum.total_durations("len", &back).unwrap(), max);
    let twice = [max.clone(), max.clone()];
    assert_eq!(RollupOp::Avg.total_durations("len", &twice).unwrap(), max);
}
