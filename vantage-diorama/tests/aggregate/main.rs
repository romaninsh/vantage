//! Behaviour of the aggregation layer against a live source: the pure
//! reductions here, the value sceneries in `values`, the derived Dios in
//! `derived`.

#[path = "../support/mod.rs"]
mod support;

mod catalog;
mod conditions;
mod derived;
mod durations;
mod values;

use ciborium::Value as CborValue;
use vantage_diorama::aggregate::{Aggregation, DerivedRows, GroupBy, Rows, Sum};
use vantage_vista::VistaMetadata;

use support::aggregate::{int, record, revenue, text};

/// The property the whole design rests on: `compute` is a pure function, so the
/// same rows always give the same answer regardless of how they were assembled.
#[tokio::test]
async fn compute_is_deterministic_across_input_orderings() {
    let forwards: Rows = [
        (
            "a".to_string(),
            record(&[("status", text("open")), ("amount", int(3))]),
        ),
        (
            "b".to_string(),
            record(&[("status", text("done")), ("amount", int(5))]),
        ),
        (
            "c".to_string(),
            record(&[("status", text("open")), ("amount", int(7))]),
        ),
    ]
    .into_iter()
    .collect();
    let backwards: Rows = forwards
        .iter()
        .rev()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let schema = VistaMetadata::new();
    let grouped = GroupBy::column("status", revenue());
    assert_eq!(
        grouped.compute(&forwards, &schema),
        grouped.compute(&backwards, &schema),
        "grouping must not depend on input order",
    );
    assert_eq!(Sum::of("amount").compute(&forwards, &schema), int(15));
}

/// Pair by pair, a date equals both its text and its midnight instant, which differ, so an order
/// made of pairs goes in circles, and a sort may even panic on it.
#[test]
fn groups_keyed_by_dates_text_and_nothing_are_ordered() {
    let keys = (0..240u32).map(|i| {
        let day = format!("2026-{:02}-{:02}", i / 28 + 1, i * 5 % 28 + 1);
        match i % 4 {
            0 => temporal(1004, &day),
            1 => text(&day),
            // The moment is a day off what the text says.
            2 => temporal(0, &format!("{day}T23:30:00-14:00")),
            _ if i == 239 => CborValue::Null,
            _ => temporal(0, &format!("{day}T00:30:00+14:00")),
        }
    });
    let rows: Rows = keys
        .enumerate()
        .map(|(i, key)| {
            (
                i.to_string(),
                record(&[("status", key), ("amount", int(1))]),
            )
        })
        .collect();
    let out = GroupBy::column("status", revenue()).compute(&rows, &VistaMetadata::new());
    let kinds: Vec<u8> = out
        .rows
        .iter()
        .map(|(_, row)| match &row["status"] {
            CborValue::Tag(..) => 0,
            CborValue::Text(_) => 1,
            _ => 2,
        })
        .collect();
    assert!(kinds.is_sorted(), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&2), "a null key is last");
}

fn temporal(tag: u64, s: &str) -> CborValue {
    CborValue::Tag(tag, Box::new(text(s)))
}

/// A row set with a stable schema but no rows still carries its columns, so a
/// grid over an empty group-by renders headers rather than nothing.
#[tokio::test]
async fn derived_rows_carry_their_schema_when_empty() {
    let empty: Rows = Rows::new();
    let out: DerivedRows =
        GroupBy::column("status", revenue()).compute(&empty, &VistaMetadata::new());
    assert!(out.is_empty());
    assert_eq!(
        out.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["status", "orders", "revenue"],
    );
}
