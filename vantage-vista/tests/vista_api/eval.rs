use std::cmp::Ordering;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::{Context, SubscriberExt};
use vantage_types::temporal::{
    TAG_DATE, TAG_DURATION, TAG_INSTANT, TAG_LEGACY_DATE, TAG_SURREAL_INSTANT, TAG_TIME,
};
use vantage_vista::eval::{cbor_cmp, cell_get};
use vantage_vista::{
    Column, ColumnFlag, Condition, FilterOp, SortDirection, VistaMetadata, VistaQuery,
};

use super::{i, rec, t};

fn cond(column: &str, op: FilterOp, value: CborValue) -> Condition {
    Condition::new(column, op, value)
}

fn nested(root: &str, leaf: &str, value: CborValue) -> CborValue {
    let _ = root;
    CborValue::Map(vec![(t(leaf), value)])
}

#[test]
fn every_operator_reads_a_flat_cell() {
    let meta = VistaMetadata::new();
    let row = rec(&[("n", i(5)), ("s", t("Hello"))]);
    let yes = |c: Condition| assert!(c.matches(&row, &meta), "{c:?}");
    let no = |c: Condition| assert!(!c.matches(&row, &meta), "{c:?}");
    yes(cond("n", FilterOp::Eq, i(5)));
    no(cond("n", FilterOp::Eq, i(6)));
    yes(cond("n", FilterOp::Ne, i(6)));
    no(cond("n", FilterOp::Ne, i(5)));
    yes(cond("n", FilterOp::Gt, i(4)));
    no(cond("n", FilterOp::Gt, i(5)));
    yes(cond("n", FilterOp::Gte, i(5)));
    no(cond("n", FilterOp::Gte, i(6)));
    yes(cond("n", FilterOp::Lt, i(6)));
    no(cond("n", FilterOp::Lt, i(5)));
    yes(cond("n", FilterOp::Lte, i(5)));
    no(cond("n", FilterOp::Lte, i(4)));
    yes(cond(
        "n",
        FilterOp::InSet,
        CborValue::Array(vec![i(1), i(5)]),
    ));
    no(cond(
        "n",
        FilterOp::InSet,
        CborValue::Array(vec![i(1), i(2)]),
    ));
    yes(cond("n", FilterOp::NotInSet, CborValue::Array(vec![i(1)])));
    no(cond("n", FilterOp::NotInSet, CborValue::Array(vec![i(5)])));
    yes(cond("s", FilterOp::Like, t("ELL")));
    no(cond("s", FilterOp::Like, t("xyz")));
}

#[test]
fn an_integer_equals_the_float_of_the_same_number() {
    let meta = VistaMetadata::new();
    let row = rec(&[("n", i(3)), ("f", CborValue::Float(3.0))]);
    assert!(cond("n", FilterOp::Eq, CborValue::Float(3.0)).matches(&row, &meta));
    assert!(cond("f", FilterOp::Eq, i(3)).matches(&row, &meta));
    assert!(
        cond(
            "n",
            FilterOp::InSet,
            CborValue::Array(vec![CborValue::Float(3.0)])
        )
        .matches(&row, &meta)
    );
    assert!(cond("n", FilterOp::Lt, CborValue::Float(4.95)).matches(&row, &meta));
}

#[test]
fn negative_zero_equals_zero() {
    assert_eq!(cbor_cmp(&CborValue::Float(-0.0), &i(0)), Ordering::Equal);
    assert_eq!(
        cbor_cmp(&CborValue::Float(-0.0), &CborValue::Float(0.0)),
        Ordering::Equal
    );
}

#[test]
fn nan_is_ordered_not_refused() {
    let nan = CborValue::Float(f64::NAN);
    assert_eq!(cbor_cmp(&nan, &nan), Ordering::Equal);
    assert_eq!(cbor_cmp(&nan, &i(1_000_000)), Ordering::Greater);
    assert_eq!(
        cbor_cmp(&CborValue::Float(-f64::NAN), &i(-1_000_000)),
        Ordering::Less
    );
}

#[test]
fn text_compares_by_code_point_and_false_precedes_true() {
    assert_eq!(cbor_cmp(&t("a"), &t("b")), Ordering::Less);
    assert_eq!(cbor_cmp(&t("b"), &t("a")), Ordering::Greater);
    assert_eq!(
        cbor_cmp(&CborValue::Bool(false), &CborValue::Bool(true)),
        Ordering::Less
    );
    assert_eq!(cbor_cmp(&i(3), &CborValue::Float(4.95)), Ordering::Less);
}

#[test]
fn datetimes_order_by_instant_across_tags_and_offsets() {
    let text = |s: &str| CborValue::Tag(0, Box::new(t(s)));
    let epoch = |parts: &[i64]| {
        CborValue::Tag(
            12,
            Box::new(CborValue::Array(parts.iter().map(|n| i(*n)).collect())),
        )
    };
    // 2026-01-01T00:00:00Z is 1767225600; `+02:00` puts 01:00 two hours earlier.
    assert_eq!(
        cbor_cmp(
            &text("2026-01-01T01:00:00+02:00"),
            &epoch(&[1_767_222_000, 0])
        ),
        Ordering::Equal
    );
    assert_eq!(
        cbor_cmp(
            &text("2026-01-01T01:00:00+02:00"),
            &text("2026-01-01T00:30:00Z")
        ),
        Ordering::Less
    );
    assert_eq!(
        cbor_cmp(&epoch(&[1_767_225_600, 5]), &epoch(&[1_767_225_600])),
        Ordering::Greater
    );
    assert_eq!(
        cbor_cmp(&epoch(&[1_767_225_600]), &text("2026-01-01T00:00:00.5Z")),
        Ordering::Less
    );
}

#[test]
fn a_datetime_is_taken_as_its_text() {
    let at = |s: &str| CborValue::Tag(0, Box::new(t(s)));
    assert_eq!(
        cbor_cmp(&at("2026-01-01T00:00:00Z"), &t("2026-01-01T00:00:00Z")),
        Ordering::Equal
    );
    assert_eq!(
        cbor_cmp(&at("2026-01-01T00:00:00Z"), &at("2026-02-01T00:00:00Z")),
        Ordering::Less
    );
    let meta = VistaMetadata::new();
    let row = rec(&[("when", at("2026-01-01T00:00:00Z"))]);
    assert!(cond("when", FilterOp::Eq, t("2026-01-01T00:00:00Z")).matches(&row, &meta));
}

#[test]
fn a_date_tag_orders_against_text_and_datetime() {
    date_orders_against_text_and_datetime(TAG_LEGACY_DATE);
    date_orders_against_text_and_datetime(TAG_DATE);
    let day = |tag| CborValue::Tag(tag, Box::new(t("2026-01-01")));
    assert_eq!(
        cbor_cmp(&day(TAG_DATE), &day(TAG_LEGACY_DATE)),
        Ordering::Equal
    );
}

fn date_orders_against_text_and_datetime(tag: u64) {
    let date = |s: &str| CborValue::Tag(tag, Box::new(t(s)));
    let at = |s: &str| CborValue::Tag(0, Box::new(t(s)));
    assert_eq!(
        cbor_cmp(&date("2026-01-01"), &t("2026-01-01")),
        Ordering::Equal
    );
    assert_eq!(
        cbor_cmp(&date("2026-01-01"), &t("2026-01-02")),
        Ordering::Less
    );
    assert_eq!(
        cbor_cmp(&date("2026-01-01"), &at("2026-01-01T00:00:00Z")),
        Ordering::Equal
    );
    assert_eq!(
        cbor_cmp(&date("2026-01-01"), &at("2026-01-01T01:00:00+02:00")),
        Ordering::Greater
    );
    let meta = VistaMetadata::new();
    let row = rec(&[("due", date("2026-01-01"))]);
    assert!(cond("due", FilterOp::Eq, t("2026-01-01")).matches(&row, &meta));
    assert!(cond("due", FilterOp::Lt, at("2026-01-01T12:00:00Z")).matches(&row, &meta));

    // Equality follows the instant, as ordering does.
    let midnight = at("2026-01-01T00:00:00Z");
    assert!(cond("due", FilterOp::Eq, midnight.clone()).matches(&row, &meta));
    assert!(!cond("due", FilterOp::Ne, midnight.clone()).matches(&row, &meta));
    assert!(cond("due", FilterOp::InSet, CborValue::Array(vec![midnight])).matches(&row, &meta));
    let stamped = rec(&[("at", at("2026-01-01T02:00:00+02:00"))]);
    assert!(cond("at", FilterOp::Eq, at("2026-01-01T00:00:00Z")).matches(&stamped, &meta));
}

#[test]
fn a_time_tag_orders_against_text_and_time() {
    let time = |s: &str| CborValue::Tag(101, Box::new(t(s)));
    assert_eq!(cbor_cmp(&time("09:30:00"), &t("09:30:00")), Ordering::Equal);
    assert_eq!(cbor_cmp(&time("09:30:00"), &t("10:00:00")), Ordering::Less);
    assert_eq!(
        cbor_cmp(&time("09:30:00"), &time("09:30:00")),
        Ordering::Equal
    );
    assert_eq!(
        cbor_cmp(&time("18:05:00"), &time("09:30:00.250")),
        Ordering::Greater
    );
    let meta = VistaMetadata::new();
    let row = rec(&[("opens", time("09:30:00"))]);
    assert!(cond("opens", FilterOp::Eq, t("09:30:00")).matches(&row, &meta));
    assert!(cond("opens", FilterOp::Gt, time("08:15:00")).matches(&row, &meta));
    assert!(!cond("opens", FilterOp::Gt, t("09:30:00")).matches(&row, &meta));
}

/// `Tag(1002)` over a map of these entries, canonical or not.
fn length(entries: &[(i64, i64)]) -> CborValue {
    let entries = entries.iter().map(|(k, v)| (i(*k), i(*v))).collect();
    CborValue::Tag(TAG_DURATION, Box::new(CborValue::Map(entries)))
}

#[test]
fn durations_order_by_length_and_text_never_does() {
    let (two_hours, ten_hours) = (length(&[(1, 7_200)]), length(&[(1, 36_000)]));
    assert_eq!(cbor_cmp(&two_hours, &ten_hours), Ordering::Less);
    // The fraction adds, so -3 s and half a second is -2.5 s.
    assert_eq!(
        cbor_cmp(&length(&[(1, -3), (-9, 500_000_000)]), &length(&[(1, -3)])),
        Ordering::Greater
    );
    let half = length(&[(1, 0), (-9, 500_000_000)]);
    let millis = length(&[(-3, 500), (1, 0)]);
    assert_eq!(cbor_cmp(&half, &millis), Ordering::Equal);

    let meta = VistaMetadata::new();
    let row = rec(&[("len", ten_hours), ("half", half)]);
    let set = |v: CborValue| CborValue::Array(vec![v]);
    assert!(cond("len", FilterOp::Gt, two_hours).matches(&row, &meta));
    assert!(cond("half", FilterOp::Eq, millis.clone()).matches(&row, &meta));
    assert!(!cond("half", FilterOp::Ne, millis.clone()).matches(&row, &meta));
    assert!(cond("half", FilterOp::InSet, set(millis)).matches(&row, &meta));
    assert!(!cond("len", FilterOp::Eq, t("10h")).matches(&row, &meta));
    assert!(!cond("len", FilterOp::InSet, set(t("10h"))).matches(&row, &meta));
    // Text sorts after every duration, whatever length it spells.
    assert!(cond("len", FilterOp::Lt, t("2h")).matches(&row, &meta));
}

#[test]
fn an_unreadable_duration_is_neither_longer_nor_shorter_than_any() {
    let meta = VistaMetadata::new();
    let unreadable = CborValue::Tag(TAG_DURATION, Box::new(t("too long")));
    let hour = length(&[(1, 3_600)]);
    for op in [FilterOp::Gt, FilterOp::Gte, FilterOp::Lt, FilterOp::Lte] {
        for (cell, operand) in [
            (&unreadable, &hour),
            (&hour, &unreadable),
            (&unreadable, &unreadable),
        ] {
            let row = rec(&[("len", cell.clone())]);
            let condition = cond("len", op, operand.clone());
            assert!(!condition.matches(&row, &meta), "{cell:?}: {condition:?}");
        }
    }
}

/// Every pair compares as its places in this list do, which makes the order
/// antisymmetric and transitive over all of them.
#[test]
fn a_column_mixing_durations_with_other_values_has_one_order() {
    let unreadable = |inner| CborValue::Tag(TAG_DURATION, Box::new(inner));
    let nan_seconds = CborValue::Map(vec![(i(1), CborValue::Float(f64::NAN))]);
    let places: Vec<Vec<CborValue>> = vec![
        vec![CborValue::Array(vec![i(1)])],
        vec![CborValue::Bool(true)],
        vec![i(-1)],
        vec![i(3), CborValue::Float(3.0)],
        vec![CborValue::Float(7_200.5)],
        vec![CborValue::Null],
        vec![length(&[(1, -300)])],
        vec![length(&[(1, 0)]), length(&[(1, 0), (-9, 0)])],
        vec![length(&[(1, 7_200)])],
        vec![
            length(&[(1, 9_900), (-9, 500_000_000)]),
            length(&[(-3, 500), (1, 9_900)]),
        ],
        vec![length(&[(1, 36_000)])],
        vec![unreadable(nan_seconds)],
        // Its debug text falls between those of ten hours and two hours.
        vec![length(&[(1, 5_000), (-9, -1)])],
        vec![length(&[])],
        vec![unreadable(t("2h"))],
        vec![CborValue::Tag(12, Box::new(CborValue::Array(vec![i(1)])))],
        vec![t("10h")],
        vec![t("2h")],
        vec![t("Tag(1002")],
        vec![t("zebra")],
    ];
    let cells: Vec<(usize, CborValue)> = places
        .into_iter()
        .enumerate()
        .flat_map(|(place, equal)| equal.into_iter().map(move |v| (place, v)))
        .collect();
    let meta = VistaMetadata::new();
    for (a_place, a) in &cells {
        let row = rec(&[("v", a.clone())]);
        for (b_place, b) in &cells {
            assert_eq!(cbor_cmp(a, b), a_place.cmp(b_place), "{a:?} vs {b:?}");
            let equal = a_place == b_place;
            let set = CborValue::Array(vec![b.clone()]);
            for condition in [
                cond("v", FilterOp::Is, b.clone()),
                cond("v", FilterOp::InSet, set),
            ] {
                assert_eq!(
                    condition.matches(&row, &meta),
                    equal,
                    "{a:?}: {condition:?}"
                );
            }
        }
    }
}

/// A date equals both its text and its midnight instant, which differ from
/// each other, so sorting by the comparison filters use has no answer and
/// Rust's sort panics.
#[test]
fn a_sort_over_mixed_kinds_has_one_order_whatever_it_starts_from() {
    let tagged = |tag, s: String| CborValue::Tag(tag, Box::new(CborValue::Text(s)));
    let mut cells = vec![
        CborValue::Null,
        t("zebra"),
        t("10h"),
        CborValue::Bool(true),
        CborValue::Float(2.5),
        // Both integers round to this float, and differ from each other.
        CborValue::Float(9_007_199_254_740_992.0),
        i(9_007_199_254_740_992),
        i(9_007_199_254_740_993),
        tagged(TAG_DATE, "soon".into()),
        tagged(TAG_TIME, "09:30:00.000000".into()),
        length(&[(1, 5_000), (-9, -1)]),
    ];
    for day in 1..=12 {
        let text = format!("2026-01-{day:02}");
        let midnight = 1_767_225_600 + (day - 1) * 86_400;
        cells.extend([
            CborValue::Text(text.clone()),
            CborValue::Text(format!("{text}T00:00:00.000000Z")),
            tagged(TAG_DATE, text.clone()),
            tagged(TAG_LEGACY_DATE, text.clone()),
            tagged(TAG_INSTANT, format!("{text}T00:00:00.000000Z")),
            tagged(TAG_INSTANT, format!("{text}T01:00:00+02:00")),
            CborValue::Tag(
                TAG_SURREAL_INSTANT,
                Box::new(CborValue::Array(vec![i(midnight), i(5)])),
            ),
            length(&[(1, day * 3_600)]),
            i(day),
        ]);
    }
    let rows: Vec<_> = cells
        .into_iter()
        .enumerate()
        .map(|(n, cell)| (format!("r{n:03}"), rec(&[("v", cell)])))
        .collect();
    assert!(rows.len() > 100);

    let meta = VistaMetadata::new();
    for direction in [SortDirection::Ascending, SortDirection::Descending] {
        let query = VistaQuery::new().with_order("v", direction);
        let mut expected = rows.clone();
        query.sort_rows(&mut expected, &meta);
        // Each step shares no factor with the 119 rows, so it visits every one.
        for step in [2, 5, 11, 29, 47, 118] {
            let mut shuffled: Vec<_> = (0..rows.len())
                .map(|n| rows[n * step % rows.len()].clone())
                .collect();
            query.sort_rows(&mut shuffled, &meta);
            assert_eq!(ids(&shuffled), ids(&expected), "{direction:?}, step {step}");
        }
        for (n, (a_id, a)) in expected.iter().enumerate() {
            for (b_id, b) in &expected[n + 1..] {
                assert_eq!(
                    query.cmp_rows((a_id, a), (b_id, b), &meta),
                    Ordering::Less,
                    "{a:?} before {b:?}"
                );
            }
        }
    }
}

#[test]
fn dates_and_instants_sort_by_moment() {
    let at = |s: &str| CborValue::Tag(TAG_INSTANT, Box::new(t(s)));
    let mut rows = vec![
        (
            "noon".to_string(),
            rec(&[("v", at("2026-01-02T12:00:00Z"))]),
        ),
        (
            "next".into(),
            rec(&[("v", CborValue::Tag(TAG_DATE, Box::new(t("2026-01-03"))))]),
        ),
        (
            "epoch".into(),
            rec(&[(
                "v",
                CborValue::Tag(
                    TAG_SURREAL_INSTANT,
                    Box::new(CborValue::Array(vec![i(1_767_225_600)])),
                ),
            )]),
        ),
        (
            "day".into(),
            rec(&[("v", CborValue::Tag(TAG_DATE, Box::new(t("2026-01-02"))))]),
        ),
        (
            "offset".into(),
            rec(&[("v", at("2026-01-02T01:00:00+02:00"))]),
        ),
    ];
    VistaQuery::new()
        .with_order("v", SortDirection::Ascending)
        .sort_rows(&mut rows, &VistaMetadata::new());
    assert_eq!(ids(&rows), ["epoch", "offset", "day", "noon", "next"]);
}

#[test]
fn mixed_types_compare_deterministically() {
    let pairs = [
        (t("a"), i(1)),
        (CborValue::Bool(true), t("a")),
        (CborValue::Null, i(1)),
        (CborValue::Array(vec![i(1)]), CborValue::Map(vec![])),
    ];
    for (a, b) in pairs {
        let forward = cbor_cmp(&a, &b);
        assert_ne!(forward, Ordering::Equal, "{a:?} vs {b:?}");
        assert_eq!(cbor_cmp(&b, &a), forward.reverse());
    }
}

#[test]
fn an_absent_cell_matches_only_the_negative_operators() {
    let meta = VistaMetadata::new();
    let row = rec(&[("other", i(1))]);
    let set = CborValue::Array(vec![i(1)]);
    assert!(cond("n", FilterOp::IsNot, i(1)).matches(&row, &meta));
    assert!(cond("n", FilterOp::NotInSet, set.clone()).matches(&row, &meta));
    for op in [
        FilterOp::Eq,
        FilterOp::Ne,
        FilterOp::Gt,
        FilterOp::Gte,
        FilterOp::Lt,
        FilterOp::Lte,
        FilterOp::Like,
    ] {
        assert!(!cond("n", op, i(1)).matches(&row, &meta));
    }
    assert!(!cond("n", FilterOp::InSet, set).matches(&row, &meta));

    // A null on either side is neither above nor below anything.
    let null = CborValue::Null;
    let values = [
        i(1),
        CborValue::Float(1.5),
        CborValue::Bool(true),
        t("a"),
        length(&[(1, 7_200)]),
        CborValue::Tag(TAG_DATE, Box::new(t("2026-01-01"))),
        CborValue::Array(vec![i(1)]),
        null.clone(),
    ];
    for op in [FilterOp::Gt, FilterOp::Gte, FilterOp::Lt, FilterOp::Lte] {
        for value in &values {
            for (cell, operand) in [(&null, value), (value, &null)] {
                let row = rec(&[("n", cell.clone())]);
                let condition = cond("n", op, operand.clone());
                assert!(!condition.matches(&row, &meta), "{cell:?}: {condition:?}");
            }
        }
        let absent = cond("n", op, null.clone());
        assert!(!absent.matches(&rec(&[]), &meta), "{absent:?}");
    }
}

#[test]
fn a_dotted_column_reads_into_nested_maps() {
    let meta = VistaMetadata::new();
    let row = rec(&[("dims", nested("dims", "w", i(7)))]);
    assert_eq!(cell_get(&row, "dims.w", &meta), Some(&i(7)));
    assert_eq!(cell_get(&row, "dims.h", &meta), None);
    assert_eq!(
        cell_get(&row, "dims", &meta),
        Some(&nested("dims", "w", i(7)))
    );
    assert!(cond("dims.w", FilterOp::Gt, i(6)).matches(&row, &meta));
    assert_eq!(cell_get(&row, "dims.w.deeper", &meta), None);
    assert_eq!(cell_get(&row, "nope.w", &meta), None);
}

/// Captures every warning `vantage_vista` emits on this thread.
struct Warnings(Arc<Mutex<Vec<String>>>);

struct Flat(String);

impl Visit for Flat {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Warnings {
    fn on_event(&self, event: &tracing::Event<'_>, _cx: Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() == tracing::Level::WARN && meta.target().starts_with("vantage_vista") {
            let mut flat = Flat(String::new());
            event.record(&mut flat);
            self.0.lock().unwrap().push(flat.0);
        }
    }
}

#[test]
fn a_condition_through_a_cell_that_is_not_a_map_warns_once() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(Warnings(log.clone()));
    let _guard = tracing::subscriber::set_default(subscriber);

    let meta = VistaMetadata::new();
    let text_place = rec(&[("place", t("Deadmines"))]);
    let condition = cond("place.lfg_dungeon_id", FilterOp::Eq, i(3272));
    assert!(!condition.matches(&text_place, &meta));
    assert!(!condition.matches(&text_place, &meta));
    let lines = log.lock().unwrap().clone();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("place.lfg_dungeon_id") && lines[0].contains("column=\"place\""),
        "{lines:?}"
    );

    // The same column on another table warns once for that table too.
    let other_table = VistaMetadata::new().with_column(Column::new("place", "String"));
    assert!(!condition.matches(&text_place, &other_table));
    assert!(!condition.matches(&text_place, &other_table));
    let lines = log.lock().unwrap().clone();
    assert_eq!(lines.len(), 2, "{lines:?}");

    let map_place = rec(&[("spot", nested("spot", "id", i(1)))]);
    let absent = rec(&[("other", i(1))]);
    let null_spot = rec(&[("spot", CborValue::Null)]);
    for row in [&map_place, &absent, &null_spot] {
        cond("spot.id", FilterOp::Eq, i(2)).matches(row, &meta);
    }
    let lines = log.lock().unwrap().clone();
    assert_eq!(lines.len(), 2, "{lines:?}");
}

#[test]
fn a_literal_dotted_key_is_read_only_when_declared() {
    let row = rec(&[("author.name", t("Ann"))]);
    assert_eq!(cell_get(&row, "author.name", &VistaMetadata::new()), None);
    let meta = VistaMetadata::new().with_column(Column::new("author.name", "String"));
    assert_eq!(cell_get(&row, "author.name", &meta), Some(&t("Ann")));
}

#[test]
fn a_query_matches_when_every_condition_and_the_search_do() {
    let meta = VistaMetadata::new();
    let row = rec(&[("a", i(1)), ("name", t("Apple"))]);
    let query = VistaQuery::new()
        .with_condition(cond("a", FilterOp::Eq, i(1)))
        .with_search("app");
    assert!(query.is_locally_evaluable());
    assert!(query.matches(&row, &meta).unwrap());

    let miss = query.clone().with_condition(cond("a", FilterOp::Eq, i(2)));
    assert!(!miss.matches(&row, &meta).unwrap());

    let no_search = VistaQuery::new().with_search("zzz");
    assert!(!no_search.matches(&row, &meta).unwrap());
    assert!(VistaQuery::new().matches(&row, &meta).unwrap());
}

#[test]
fn a_query_holding_a_native_condition_is_not_evaluated() {
    let mut query = VistaQuery::new();
    query.native.push("raw".into());
    assert!(!query.is_locally_evaluable());
    let err = query
        .matches(&rec(&[("a", i(1))]), &VistaMetadata::new())
        .unwrap_err();
    assert!(err.is_incorrect_usage(), "{err:?}");
}

fn searchable_meta() -> VistaMetadata {
    VistaMetadata::new()
        .with_column(Column::new("name", "String").with_flag(ColumnFlag::Searchable))
        .with_column(Column::new("note", "String"))
}

#[test]
fn search_is_a_case_insensitive_substring() {
    let meta = VistaMetadata::new();
    let row = rec(&[("name", t("Delorean"))]);
    assert!(
        VistaQuery::new()
            .with_search("LOR")
            .matches(&row, &meta)
            .unwrap()
    );
    assert!(
        !VistaQuery::new()
            .with_search("flux")
            .matches(&row, &meta)
            .unwrap()
    );
    assert!(
        VistaQuery::new()
            .with_search("")
            .matches(&row, &meta)
            .unwrap()
    );
}

#[test]
fn search_reads_numbers_bools_tags_and_nested_values_as_text() {
    let meta = VistaMetadata::new();
    let row = rec(&[
        ("n", i(1985)),
        ("f", CborValue::Float(2.5)),
        ("b", CborValue::Bool(true)),
        (
            "id",
            CborValue::Tag(
                8,
                Box::new(CborValue::Array(vec![t("client"), t("bristol")])),
            ),
        ),
        (
            "deep",
            CborValue::Map(vec![(
                t("list"),
                CborValue::Array(vec![CborValue::Map(vec![(t("k"), t("hidden"))])]),
            )]),
        ),
        ("nothing", CborValue::Null),
        ("raw", CborValue::Bytes(b"secret".to_vec())),
    ]);
    let found = |needle: &str| {
        VistaQuery::new()
            .with_search(needle)
            .matches(&row, &meta)
            .unwrap()
    };
    assert!(found("1985"));
    assert!(found("2.5"));
    assert!(found("true"));
    assert!(found("bristol"));
    assert!(found("hidden"));
    assert!(!found("null"));
    assert!(!found("secret"));
    assert!(!found("list"));
}

#[test]
fn search_and_like_read_a_duration_as_people_see_it() {
    let meta = VistaMetadata::new();
    let row = rec(&[("len", length(&[(1, 9_900)]))]);
    let found = |needle: &str| {
        let searched = VistaQuery::new()
            .with_search(needle)
            .matches(&row, &meta)
            .unwrap();
        let like = cond("len", FilterOp::Like, t(needle)).matches(&row, &meta);
        assert_eq!(searched, like, "search and like differ on {needle:?}");
        searched
    };
    for needle in ["2h45m", "2h 45m", "2H", "45m", ""] {
        assert!(found(needle), "{needle:?}");
    }
    for needle in ["9900", "3h", "map", " "] {
        assert!(!found(needle), "{needle:?}");
    }
    assert!(cond("len", FilterOp::Like, length(&[(1, 9_900)])).matches(&row, &meta));

    let nested = rec(&[("laps", CborValue::Array(vec![length(&[(1, 9_900)])]))]);
    let search = |needle| {
        VistaQuery::new()
            .with_search(needle)
            .matches(&nested, &meta)
    };
    assert!(search("2h 45m").unwrap());
    assert!(!search("9900").unwrap());
}

#[test]
fn search_reads_only_searchable_columns_when_some_are_flagged() {
    let meta = searchable_meta();
    let row = rec(&[("name", t("apple")), ("note", t("secret"))]);
    assert!(
        VistaQuery::new()
            .with_search("app")
            .matches(&row, &meta)
            .unwrap()
    );
    assert!(
        !VistaQuery::new()
            .with_search("secret")
            .matches(&row, &meta)
            .unwrap()
    );

    let none_flagged = VistaMetadata::new()
        .with_column(Column::new("name", "String"))
        .with_column(Column::new("note", "String"));
    assert!(
        VistaQuery::new()
            .with_search("secret")
            .matches(&row, &none_flagged)
            .unwrap()
    );
}

fn people() -> Vec<(String, vantage_types::Record<CborValue>)> {
    vec![
        ("p1".into(), rec(&[("n", i(2))])),
        ("p2".into(), rec(&[("n", CborValue::Null)])),
        ("p3".into(), rec(&[("n", i(1))])),
        ("p4".into(), rec(&[])),
        ("p5".into(), rec(&[("n", i(2))])),
    ]
}

fn ids(rows: &[(String, vantage_types::Record<CborValue>)]) -> Vec<&str> {
    rows.iter().map(|(id, _)| id.as_str()).collect()
}

#[test]
fn absent_and_null_cells_sort_last_both_ways_and_ties_break_on_id() {
    let meta = VistaMetadata::new();
    let mut rows = people();
    VistaQuery::new()
        .with_order("n", SortDirection::Ascending)
        .sort_rows(&mut rows, &meta);
    assert_eq!(ids(&rows), ["p3", "p1", "p5", "p2", "p4"]);

    let mut rows = people();
    VistaQuery::new()
        .with_order("n", SortDirection::Descending)
        .sort_rows(&mut rows, &meta);
    assert_eq!(ids(&rows), ["p1", "p5", "p3", "p2", "p4"]);
}

#[test]
fn without_an_order_the_rows_keep_their_order() {
    let mut rows = people();
    VistaQuery::new().sort_rows(&mut rows, &VistaMetadata::new());
    assert_eq!(ids(&rows), ["p1", "p2", "p3", "p4", "p5"]);
}

#[test]
fn cmp_rows_agrees_with_sort_rows() {
    let meta = VistaMetadata::new();
    let query = VistaQuery::new().with_order("n", SortDirection::Ascending);
    let mut rows = people();
    query.sort_rows(&mut rows, &meta);
    for pair in rows.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        assert_eq!(
            query.cmp_rows((&a.0, &a.1), (&b.0, &b.1), &meta),
            Ordering::Less
        );
    }
    let first = &rows[0];
    assert_eq!(
        query.cmp_rows((&first.0, &first.1), (&first.0, &first.1), &meta),
        Ordering::Equal
    );
    let unordered = VistaQuery::new();
    assert_eq!(
        unordered.cmp_rows(("a", &rec(&[])), ("b", &rec(&[])), &meta),
        Ordering::Less
    );
}

#[test]
fn a_dotted_order_column_walks_the_path() {
    let meta = VistaMetadata::new();
    let mut rows = vec![
        ("a".to_string(), rec(&[("dims", nested("dims", "w", i(9)))])),
        ("b".to_string(), rec(&[("dims", nested("dims", "w", i(3)))])),
    ];
    VistaQuery::new()
        .with_order("dims.w", SortDirection::Ascending)
        .sort_rows(&mut rows, &meta);
    assert_eq!(ids(&rows), ["b", "a"]);
}
