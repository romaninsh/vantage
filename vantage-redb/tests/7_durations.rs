//! Test 7: a `TimeDelta` column.
//!
//! redb has no vista, so `check_durations` can't run here. These hold the typed table to the
//! rules of it that apply: redb has no order, no ranges and no totals.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use redb::TableDefinition;
use vantage_dataset::prelude::*;
use vantage_redb::operation::RedbOperation;
use vantage_redb::types::{decode_record, encode_record};
use vantage_redb::{AnyRedbType, Redb};
use vantage_table::column::core::Column;
use vantage_table::column::flags::ColumnFlag;
use vantage_table::pagination::Pagination;
use vantage_table::table::Table;
use vantage_table::traits::table_source::TableSource;
use vantage_types::temporal::{TAG_DURATION, duration};
use vantage_types::{EmptyEntity, Record};

const TASK: TableDefinition<&str, &[u8]> = TableDefinition::new("task");

type Tasks = Table<Redb, EmptyEntity>;

fn tasks() -> (tempfile::NamedTempFile, Tasks) {
    let path = tempfile::NamedTempFile::new().unwrap();
    let db = Redb::create(path.path()).unwrap();
    let table = Table::<Redb, EmptyEntity>::new("task", db)
        .with_id_column("id")
        .with_column(Column::<TimeDelta>::new("len").with_flag(ColumnFlag::Indexed))
        .with_column_of::<Option<TimeDelta>>("spent");
    (path, table)
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn int(n: i64) -> CborValue {
    CborValue::Integer(n.into())
}

fn tagged(tag: u64, value: CborValue) -> CborValue {
    CborValue::Tag(tag, Box::new(value))
}

fn millis(n: i64) -> CborValue {
    duration(&TimeDelta::milliseconds(n))
}

fn row(cells: &[(&str, CborValue)]) -> Record<AnyRedbType> {
    cells
        .iter()
        .map(|(k, v)| (k.to_string(), AnyRedbType::untyped(v.clone())))
        .collect()
}

fn len(value: CborValue) -> Record<AnyRedbType> {
    row(&[("len", value)])
}

fn len_of(row: &Record<AnyRedbType>) -> CborValue {
    row["len"].value().clone()
}

/// Writes a row past the driver, without an index entry: a lookup can't find it.
fn seed(table: &Tasks, id: &str, row: &Record<AnyRedbType>) {
    let txn = table.data_source().database().begin_write().unwrap();
    let bytes = encode_record(row).unwrap();
    txn.open_table(TASK)
        .unwrap()
        .insert(id, bytes.as_slice())
        .unwrap();
    txn.commit().unwrap();
}

/// `len` of row `id` as it is on disk.
fn stored(table: &Tasks, id: &str) -> CborValue {
    let txn = table.data_source().database().begin_read().unwrap();
    let main = txn.open_table(TASK).unwrap();
    let bytes = main.get(id).unwrap().expect("the row is stored");
    len_of(&decode_record(bytes.value()).unwrap())
}

async fn ids(table: Tasks) -> Vec<String> {
    let mut ids: Vec<String> = table.list_values().await.unwrap().into_keys().collect();
    ids.sort();
    ids
}

async fn ids_where(table: &Tasks, value: CborValue) -> Vec<String> {
    let equals = table["len"].clone().eq(AnyRedbType::untyped(value));
    ids(table.clone().with_condition(equals)).await
}

#[tokio::test]
async fn durations_are_stored_and_returned_canonical() {
    let (_tmp, table) = tasks();
    let half = CborValue::Map(vec![(int(1), int(9900)), (int(-3), int(500))]);
    let longest = duration(&TimeDelta::MAX);
    let shortest = duration(&-TimeDelta::MAX);
    for (i, (given, wanted)) in [
        (millis(9_900_000), millis(9_900_000)),
        (tagged(13, text("2h45m")), millis(9_900_000)),
        (
            tagged(14, CborValue::Array(vec![int(9900)])),
            millis(9_900_000),
        ),
        (tagged(TAG_DURATION, half), millis(9_900_500)),
        (text("2h 45m"), millis(9_900_000)),
        (text("PT2H45M"), millis(9_900_000)),
        (text("-02:45:00.5"), millis(-9_900_500)),
        (text("0s"), millis(0)),
        (longest.clone(), longest),
        (shortest.clone(), shortest),
        (text(""), CborValue::Null),
        (CborValue::Null, CborValue::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let id = i.to_string();
        let inserted = table.insert_value(&id, &len(given.clone())).await.unwrap();
        assert_eq!(len_of(&inserted.into_record().unwrap()), wanted);
        assert_eq!(stored(&table, &id), wanted, "{given:?}");
        let read = table.get_value(&id).await.unwrap().unwrap();
        assert_eq!(len_of(&read), wanted, "{given:?}");
    }

    let given = |minutes: i64| len(text(&format!("{minutes}m")));
    let replaced = table.replace_value("0", &given(62)).await.unwrap();
    assert_eq!(len_of(&replaced), millis(62 * 60_000));
    let patched = table.patch_value("0", &given(63)).await.unwrap();
    assert_eq!(len_of(&patched), millis(63 * 60_000));
    assert_eq!(stored(&table, "0"), millis(63 * 60_000));
}

#[tokio::test]
async fn what_isnt_a_duration_is_refused_by_name() {
    let (_tmp, table) = tasks();
    table.insert_value("old", &len(text("2h"))).await.unwrap();
    let too_long = CborValue::Map(vec![(int(1), int(i64::MAX))]);
    for (given, shown) in [
        (int(90), "90"),
        (CborValue::Float(1.5), "1.5"),
        (text("90"), "90"),
        (text("soon"), "soon"),
        (text("1y"), "1y"),
        (tagged(TAG_DURATION, too_long), "9223372036854775807"),
    ] {
        let new = len(given.clone());
        for refused in [
            table.insert_value("new", &new).await.map(|_| ()),
            table.replace_value("old", &new).await.map(|_| ()),
            table.patch_value("old", &new).await.map(|_| ()),
        ] {
            let e = refused.unwrap_err();
            assert!(e.is_invalid_value(), "{e}");
            let e = e.to_string();
            assert!(e.contains("`len`") && e.contains(shown), "{e}");
        }
        assert!(table.get_value("new").await.unwrap().is_none());
        assert_eq!(stored(&table, "old"), millis(7_200_000));
        let equals = table["len"].clone().eq(AnyRedbType::untyped(given));
        let filtered = table.clone().with_condition(equals).list_values().await;
        assert!(filtered.unwrap_err().to_string().contains("`len`"));
    }
}

/// What a row stored before the column was a duration may hold.
#[tokio::test]
async fn stored_forms_read_canonical_or_fail_by_name() {
    let (_tmp, table) = tasks();
    let pair = tagged(14, CborValue::Array(vec![int(7200)]));
    seed(&table, "a", &len(pair));
    seed(
        &table,
        "b",
        &row(&[("len", text("PT45M")), ("spent", text("5m"))]),
    );
    let rows = table.list_values().await.unwrap();
    assert_eq!(len_of(&rows["a"]), millis(7_200_000));
    assert_eq!(len_of(&rows["b"]), millis(2_700_000));
    assert_eq!(*rows["b"]["spent"].value(), millis(300_000));

    let (_tmp, table) = tasks();
    seed(&table, "u", &len(text("1 mon")));
    let mut page = table.clone();
    page.set_pagination(Some(Pagination::new(1, 1)));
    for read in [
        table.get_value("u").await.map(|_| ()),
        table.list_values().await.map(|_| ()),
        page.list_values().await.map(|_| ()),
        table.get_some_value().await.map(|_| ()),
    ] {
        let e = read.unwrap_err().to_string();
        assert!(e.contains("`len`") && e.contains("1 mon"), "{e}");
    }
    // The way to repair it.
    table.patch_value("u", &len(text("30d"))).await.unwrap();
    assert_eq!(ids_where(&table, text("720h")).await, ["u"]);
}

/// Rows indexed while the column was text keep that key, and redb never fills an index for rows
/// already stored: a lookup misses them until they are written again.
#[tokio::test]
async fn a_length_indexed_as_text_is_found_once_rewritten() {
    let (_tmp, table) = tasks();
    let before = Table::<Redb, EmptyEntity>::new("task", table.data_source().clone())
        .with_id_column("id")
        .with_column(Column::<String>::new("len").with_flag(ColumnFlag::Indexed));
    for (id, form) in [("a", "2h"), ("b", "PT2H")] {
        before.insert_value(id, &len(text(form))).await.unwrap();
    }
    let rows = table.list_values().await.unwrap();
    for id in ["a", "b"] {
        assert_eq!(len_of(&rows[id]), millis(7_200_000));
        for form in [text("2h"), text("PT2H"), millis(7_200_000)] {
            let found = ids_where(&table, form).await;
            assert!(!found.contains(&id.to_string()), "{id}: {found:?}");
        }
        table.replace_value(id, &rows[id]).await.unwrap();
        let found = ids_where(&table, text("2h")).await;
        assert!(found.contains(&id.to_string()), "{id}: {found:?}");
    }
    // The text's own entries went with the rewrite.
    let equals = before["len"].clone().eq(AnyRedbType::untyped(text("2h")));
    assert!(ids(before.with_condition(equals)).await.is_empty());
}

/// A list of lengths isn't one.
#[tokio::test]
async fn a_list_of_durations_is_left_as_given() {
    let (_tmp, table) = tasks();
    let table = table.with_column_of::<Vec<TimeDelta>>("laps");
    let laps = CborValue::Array(vec![millis(1000), millis(2000)]);
    let given = row(&[("laps", laps.clone())]);
    let inserted = table.insert_value("l", &given).await.unwrap();
    assert_eq!(*inserted.into_record().unwrap()["laps"].value(), laps);
}

/// One length has one index key, whatever form it was written or asked for in.
#[tokio::test]
async fn an_index_finds_a_length_in_any_form() {
    let (_tmp, table) = tasks();
    for (id, given) in [
        ("a", text("2h")),
        ("b", tagged(13, text("120m"))),
        ("c", text("10h")),
    ] {
        table.insert_value(id, &len(given)).await.unwrap();
    }
    for form in [text("PT2H"), text("02:00:00"), millis(7_200_000)] {
        assert_eq!(ids_where(&table, form).await, ["a", "b"]);
    }
    let either = [text("120m"), text("600m")].map(AnyRedbType::untyped);
    let within = table
        .clone()
        .with_condition(table["len"].clone().in_(either));
    assert_eq!(ids(within).await, ["a", "b", "c"]);

    table.patch_value("a", &len(text("10h"))).await.unwrap();
    table.replace_value("b", &len(text(""))).await.unwrap();
    assert!(ids_where(&table, text("2h")).await.is_empty());
    assert_eq!(ids_where(&table, text("10h")).await, ["a", "c"]);
}

#[tokio::test]
async fn a_set_narrowed_by_a_duration_takes_its_row_back() {
    let (_tmp, table) = tasks();
    table.insert_value("n", &len(text("2h"))).await.unwrap();
    let any = [text("120m")].map(AnyRedbType::untyped);
    let equals = |form| table["len"].clone().eq(AnyRedbType::untyped(form));
    // An equality fills a new row's length, in the form a column keeps.
    let two = table.clone().with_condition(equals(text("120m")));
    two.insert_value("filled", &row(&[])).await.unwrap();
    assert_eq!(stored(&table, "filled"), millis(7_200_000));
    for narrowed in [
        table.clone().with_condition(equals(millis(7_200_000))),
        two,
        table.clone().with_condition(table["len"].clone().in_(any)),
    ] {
        let row = narrowed.get_value("n").await.unwrap().expect("in the set");
        narrowed.replace_value("n", &row).await.unwrap();
        narrowed.patch_value("n", &row).await.unwrap();
        let moved = narrowed.patch_value("n", &len(text("3h"))).await;
        assert!(moved.unwrap_err().is_conflict());
        assert_eq!(stored(&table, "n"), millis(7_200_000));
    }
}

/// Refused, so a caller adds them up itself.
#[tokio::test]
async fn redb_offers_no_totals() {
    let (_tmp, table) = tasks();
    let (db, column) = (table.data_source(), &table["len"]);
    assert!(db.get_table_sum(&table, column).await.is_err());
    assert!(db.get_table_min(&table, column).await.is_err());
    assert!(db.get_table_max(&table, column).await.is_err());
}
