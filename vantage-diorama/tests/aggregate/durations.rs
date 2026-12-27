//! Aggregations over a duration column, past what `check_durations` reaches in
//! `tests/vista_contract.rs`.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_diorama::aggregate::{
    Aggregation, AsRows, Avg, Conditions, Count, Max, Min, Rows, Sum, Where,
};
use vantage_types::temporal::{as_duration, duration};
use vantage_vista::{Column, VistaMetadata};

use crate::support::aggregate::{int, record, text};

fn schema() -> VistaMetadata {
    VistaMetadata::new().with_column(Column::new("len", "duration"))
}

fn rows(cells: impl IntoIterator<Item = CborValue>) -> Rows {
    cells
        .into_iter()
        .enumerate()
        .map(|(i, len)| (i.to_string(), record(&[("len", len)])))
        .collect()
}

fn minutes(n: i64) -> CborValue {
    duration(&TimeDelta::minutes(n))
}

#[test]
fn an_operand_matches_a_duration_column_by_length() {
    let row = |len| record(&[("len", len)]);
    let surreal = |tag, inner| CborValue::Tag(tag, Box::new(inner));
    for given in [
        text("2h45m"),
        text("PT2H45M"),
        text("165m"),
        surreal(13, text("2h45m")),
        surreal(14, CborValue::Array(vec![int(9900)])),
    ] {
        let term = Conditions::new().eq("len", given.clone());
        assert!(term.matches(&row(minutes(165)), &schema()), "{given:?}");
        assert!(!term.matches(&row(minutes(164)), &schema()), "{given:?}");
    }
}

/// Matching nothing would total to a zero that looks right.
#[test]
fn a_where_on_what_isnt_a_duration_answers_with_the_reason() {
    let cells = rows([minutes(165)]);
    for given in [text("soon"), int(9900)] {
        let long = || Conditions::new().eq("len", given.clone());
        assert!(!long().matches(&cells["0"], &schema()), "{given:?}");
        let total = Where::new(long(), Sum::of("len")).compute(&cells, &schema());
        assert!(why(total).contains("`len`"));
        let count = Where::new(long(), Count::rows()).compute(&cells, &schema());
        assert!(why(count).contains("`len`"));
        let table = Where::new(long(), AsRows::new("n", Count::rows()));
        let table = table.compute(&cells, &schema());
        assert_eq!(table.rows.len(), 1);
        assert!(format!("{:?}", table.rows).contains("`len`"));
    }
}

/// An augmented column isn't in the schema an aggregation gets. Its cells say what it holds.
#[test]
fn an_operand_on_an_undeclared_column_of_durations_is_a_length() {
    let cells = rows([CborValue::Null, minutes(5), minutes(165)]);
    let schema = VistaMetadata::new();
    let long = |given| Conditions::new().eq("len", given);
    let sum = |given| Where::new(long(given), Sum::of("len")).compute(&cells, &schema);
    assert_eq!(sum(text("PT2H45M")), minutes(165));
    assert_eq!(long(text("165m")).narrow(&cells, &schema).len(), 1);
    assert!(long(text("165m")).matches(&cells["2"], &schema));
    for given in [text("soon"), int(9900)] {
        assert!(why(sum(given)).contains("`len`"));
    }
}

/// The reason held by a duration no reader takes.
fn why(total: CborValue) -> String {
    assert_eq!(as_duration(&total), None, "{total:?}");
    match total {
        CborValue::Tag(1002, reason) => reason.into_text().expect("a reason"),
        other => panic!("not a refused duration: {other:?}"),
    }
}

/// A column nobody declared holds durations when its cells do.
#[test]
fn an_undeclared_column_of_durations_is_totalled_as_durations() {
    let cells = rows([minutes(45), CborValue::Null, minutes(120)]);
    let schema = VistaMetadata::new();
    assert_eq!(Sum::of("len").compute(&cells, &schema), minutes(165));
    let seconds = CborValue::Array(vec![CborValue::Integer(7200.into())]);
    let surreal = rows([CborValue::Tag(14, Box::new(seconds))]);
    assert_eq!(Sum::of("len").compute(&surreal, &schema), minutes(120));
    assert_eq!(Min::of("len").compute(&cells, &schema), minutes(45));
    assert_eq!(Max::of("len").compute(&cells, &schema), minutes(120));
}

#[test]
fn no_lengths_sum_to_a_zero_duration_and_have_no_mean_min_or_max() {
    let cells = rows([CborValue::Null]);
    assert_eq!(Sum::of("len").compute(&cells, &schema()), minutes(0));
    assert_eq!(Avg::of("len").compute(&cells, &schema()), CborValue::Null);
    assert_eq!(Min::of("len").compute(&cells, &schema()), CborValue::Null);
    assert_eq!(Max::of("len").compute(&cells, &schema()), CborValue::Null);
}

/// 1s and 512ns over 1024 rows is exactly 976563ns, half of which each part of the sum gives.
#[test]
fn a_mean_of_whole_nanoseconds_is_exact() {
    let mut lengths = vec![TimeDelta::zero(); 1023];
    lengths.push(TimeDelta::new(1, 512).unwrap());
    let mean = |sign: i32| {
        let cells = rows(lengths.iter().map(|d| duration(&(*d * sign))));
        as_duration(&Avg::of("len").compute(&cells, &schema()))
    };
    assert_eq!(mean(1), Some(TimeDelta::nanoseconds(976_563)));
    assert_eq!(mean(-1), Some(TimeDelta::nanoseconds(-976_563)));
}

/// Skipping the cell, or clamping, would give a wrong total that looks right.
#[test]
fn a_total_that_cant_be_told_is_an_unreadable_duration_saying_why() {
    let unreadable = rows([minutes(45), int(90)]);
    for total in [
        Sum::of("len").compute(&unreadable, &schema()),
        Avg::of("len").compute(&unreadable, &schema()),
        Min::of("len").compute(&unreadable, &schema()),
        Max::of("len").compute(&unreadable, &schema()),
    ] {
        let why = why(total);
        assert!(why.contains("`len`") && why.contains("90"), "{why}");
    }
    let too_long = rows([duration(&TimeDelta::MAX), minutes(1)]);
    let why = why(Sum::of("len").compute(&too_long, &schema()));
    assert!(why.contains("`len`") && why.contains("too long"), "{why}");
}

/// Only the answer has to fit a duration, not the sum on the way to it.
#[test]
fn a_total_that_fits_is_told_whatever_the_order_of_its_rows() {
    let max = || duration(&TimeDelta::MAX);
    let cells = rows([max(), minutes(1), minutes(-2)]);
    let sum = duration(&(TimeDelta::MAX - TimeDelta::minutes(1)));
    assert_eq!(Sum::of("len").compute(&cells, &schema()), sum);
    let mean = Avg::of("len").compute(&rows([max(), max()]), &schema());
    assert_eq!(mean, max());
}

#[test]
fn a_total_presented_as_a_row_is_declared_a_duration() {
    let out = AsRows::new("total", Sum::of("len")).compute(&rows([minutes(45)]), &schema());
    assert_eq!(out.columns[0].original_type.as_deref(), Some("duration"));
}
