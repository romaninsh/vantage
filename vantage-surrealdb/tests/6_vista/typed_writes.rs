//! Writes typed by the declared column (lender #1, #3, #13): date text into a
//! `datetime` field, `table:key` text into a `record<…>` field, no value as
//! `NONE`, and the schema mismatch report.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use ciborium::Value as CborValue;
use vantage_dataset::contract::check_round_trip;
use vantage_dataset::prelude::*;
use vantage_expressions::ExprDataSource;
use vantage_surrealdb::operation::SurrealOperation;
use vantage_surrealdb::surrealdb::SurrealDB;
use vantage_surrealdb::vista::SurrealVistaSpec;
use vantage_surrealdb::{AnySurrealType, surreal_expr};
use vantage_table::table::{BuildKind, RollupOp, Table, TableInjector};
use vantage_types::temporal::{self, TAG_DATE, TAG_INSTANT, TAG_TIME};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{FilterOp, SpecResolver, VistaFactory};

use super::{TestResult, setup};

fn record(fields: Vec<(&str, CborValue)>) -> Record<CborValue> {
    fields
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn instant(at: &str) -> CborValue {
    CborValue::Tag(TAG_INSTANT, Box::new(text(at)))
}

fn date(day: &str) -> CborValue {
    CborValue::Tag(TAG_DATE, Box::new(text(day)))
}

fn link(table: &str, key: &str) -> CborValue {
    CborValue::Tag(8, Box::new(CborValue::Array(vec![text(table), text(key)])))
}

/// Run each `;`-separated statement of `sql`.
pub(crate) async fn define(db: &SurrealDB, sql: &str) -> TestResult {
    for statement in sql.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        db.execute(&surreal_expr!(statement)).await?;
    }
    Ok(())
}

const DEC_10: &str = "2026-12-10";
const DEC_10_AT_0: &str = "2026-12-10T00:00:00.000000Z";
const DEC_10_AT_10: &str = "2026-12-10T10:00:00.000000Z";

/// lender #1: `type: date` / `type: timestamp` text reaches a `TYPE datetime`
/// field as a datetime, and reads back as a date or an instant; a date column
/// refuses a time of day, and text that isn't a date is `InvalidValue` naming
/// the column.
#[tokio::test]
async fn date_and_timestamp_text_is_written_as_a_datetime() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE loan SCHEMAFULL; \
         DEFINE FIELD due_date ON loan TYPE datetime; \
         DEFINE FIELD funded_at ON loan TYPE datetime;",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: loan
columns:
  id: { type: thing, flags: [id] }
  due_date: { type: date }
  funded_at: { type: timestamp }
"#,
    )?;

    vista
        .insert_value(
            "a",
            &record(vec![
                ("due_date", text("2026-12-10")),
                ("funded_at", text("2026-12-10T10:00:00Z")),
            ]),
        )
        .await?;
    vista
        .insert_value(
            "b",
            &record(vec![
                ("due_date", text("2026-12-10T00:00:00Z")),
                ("funded_at", text("2026-12-10")),
            ]),
        )
        .await?;
    let a = vista.get_value("a").await?.expect("inserted");
    let b = vista.get_value("b").await?.expect("inserted");
    assert_eq!(a.get("due_date"), Some(&date(DEC_10)));
    assert_eq!(a.get("funded_at"), Some(&instant(DEC_10_AT_10)));
    assert_eq!(b.get("due_date"), Some(&date(DEC_10)));
    assert_eq!(b.get("funded_at"), Some(&instant(DEC_10_AT_0)));

    let later = record(vec![("due_date", text("2026-12-10T10:00:00Z"))]);
    let err = vista
        .patch_value("a", &later)
        .await
        .expect_err("not a date");
    assert!(err.is_invalid_value(), "{err:?}");
    let err = vista
        .patch_value("a", &record(vec![("funded_at", text("next week"))]))
        .await
        .expect_err("not a timestamp");
    assert!(err.is_invalid_value(), "{err:?}");
    assert!(format!("{err:?}").contains("funded_at"), "{err:?}");

    // A datetime another writer stored at 10:00 in the date column is no
    // date: reading it is an error naming the column and the value.
    db.execute(&surreal_expr!(
        "CREATE loan:c SET due_date = d'2026-12-10T10:00:00Z', funded_at = d'2026-12-10T10:00:00Z'"
    ))
    .await?;
    let err = vista.get_value("c").await.expect_err("not a date");
    let shown = err.to_string();
    assert!(shown.contains("`due_date` of `loan`"), "{shown}");
    assert!(shown.contains("2026-12-10T10:00:00"), "{shown}");
    Ok(())
}

/// A `json` column stores a map as one object and an array as one array, in
/// a `TYPE object` field too, takes JSON text holding one, and refuses a
/// scalar naming the column.
#[tokio::test]
async fn json_column_stores_a_map_or_an_array_as_one_value() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE doc SCHEMAFULL; \
         DEFINE FIELD meta ON doc TYPE option<object> FLEXIBLE; \
         DEFINE FIELD list ON doc TYPE option<array>;",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        "name: doc\ncolumns:\n  id: { type: thing, flags: [id] }\n  \
         meta: { type: json }\n  list: { type: json }\n",
    )?;
    // SurrealDB keeps an object's keys sorted.
    let meta = CborValue::Map(vec![
        (text("n"), CborValue::Integer(1.into())),
        (text("tags"), CborValue::Array(vec![text("a")])),
    ]);
    vista
        .insert_value(
            "a",
            &record(vec![("meta", meta.clone()), ("list", text(r#"[1, "b"]"#))]),
        )
        .await?;
    let a = vista.get_value("a").await?.expect("inserted");
    assert_eq!(a.get("meta"), Some(&meta));
    assert_eq!(
        a.get("list"),
        Some(&CborValue::Array(vec![
            CborValue::Integer(1.into()),
            text("b")
        ]))
    );

    let err = vista
        .insert_value("b", &record(vec![("meta", CborValue::Integer(5.into()))]))
        .await
        .expect_err("a scalar is no json value");
    assert!(err.is_invalid_value(), "{err:?}");
    assert!(format!("{err:?}").contains("meta"), "{err:?}");
    Ok(())
}

/// lender #3: on a `references:` column, `table:key` text and a bare key are
/// written as a record link; a link to another table is refused; a plain
/// text column keeps `table:key` as text.
#[tokio::test]
async fn reference_text_is_written_as_a_record_link() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE session SCHEMAFULL; \
         DEFINE FIELD login ON session TYPE record<login>; \
         DEFINE FIELD label ON session TYPE string;",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: session
columns:
  id: { type: thing, flags: [id] }
  login: { type: string, references: login }
  label: { type: string }
"#,
    )?;

    vista
        .insert_value(
            "a",
            &record(vec![
                ("login", text("login:bob")),
                ("label", text("login:bob")),
            ]),
        )
        .await?;
    vista
        .insert_value(
            "b",
            &record(vec![("login", text("ann")), ("label", text("x"))]),
        )
        .await?;
    let a = vista.get_value("a").await?.expect("inserted");
    let b = vista.get_value("b").await?.expect("inserted");
    assert_eq!(a.get("login"), Some(&link("login", "bob")));
    assert_eq!(a.get("label"), Some(&text("login:bob")));
    assert_eq!(b.get("login"), Some(&link("login", "ann")));

    let err = vista
        .patch_value("a", &record(vec![("login", text("client:bob"))]))
        .await
        .expect_err("a link to another table");
    assert!(err.is_invalid_value(), "{err:?}");
    Ok(())
}

/// lender #13: no value (`()` from Rhai is null, a cleared form field is
/// `""`) on a typed column is written as `NONE`, which an `option<…>` field
/// takes and a patch uses to remove the field.
#[tokio::test]
async fn no_value_on_a_typed_column_is_written_as_none() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE loan SCHEMAFULL; \
         DEFINE FIELD closed_at ON loan TYPE option<datetime>; \
         DEFINE FIELD amount ON loan TYPE option<decimal>; \
         DEFINE FIELD borrower ON loan TYPE option<record<client>>;",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: loan
columns:
  id: { type: thing, flags: [id] }
  closed_at: { type: timestamp }
  amount: { type: decimal }
  borrower: { type: string, references: client }
"#,
    )?;

    vista
        .insert_value(
            "a",
            &record(vec![
                ("closed_at", CborValue::Null),
                ("amount", text("")),
                ("borrower", CborValue::Null),
            ]),
        )
        .await?;
    vista
        .patch_value(
            "a",
            &record(vec![
                ("closed_at", text("2026-12-10")),
                ("amount", CborValue::Float(10.5)),
                ("borrower", text("client:ann")),
            ]),
        )
        .await?;
    let set = vista.get_value("a").await?.expect("patched");
    assert_eq!(set.get("closed_at"), Some(&instant(DEC_10_AT_0)));
    assert_eq!(
        set.get("amount"),
        Some(&CborValue::Tag(10, Box::new(text("10.5"))))
    );

    vista
        .patch_value(
            "a",
            &record(vec![
                ("closed_at", CborValue::Null),
                ("amount", CborValue::Null),
                ("borrower", text("")),
            ]),
        )
        .await?;
    let cleared = vista.get_value("a").await?.expect("patched");
    for column in ["closed_at", "amount", "borrower"] {
        assert!(
            matches!(
                cleared.get(column),
                None | Some(CborValue::Null) | Some(CborValue::Tag(6, _))
            ),
            "{column}: {:?}",
            cleared.get(column)
        );
    }

    // A Rust-typed table declaring `Option<DateTime<Utc>>` types a value as
    // `DateTime<Utc>` does.
    let table = Table::<SurrealDB, EmptyEntity>::new("loan", db.clone())
        .with_id_column("id")
        .with_column_of::<Option<DateTime<Utc>>>("closed_at");
    db.vista_factory()
        .from_table(table)?
        .patch_value("a", &record(vec![("closed_at", text("2026-12-10"))]))
        .await?;
    let set = vista.get_value("a").await?.expect("patched");
    assert_eq!(set.get("closed_at"), Some(&instant(DEC_10_AT_0)));
    Ok(())
}

/// Null on a text column is written as `NONE`, which `option<string>` takes
/// and which removes the field; `""` is a text and stays one. A field the
/// schema check found to take `NULL` but not `NONE` still gets `NULL`.
#[tokio::test]
async fn null_on_a_text_column_removes_the_field() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE tag SCHEMAFULL; \
         DEFINE FIELD icon ON tag TYPE option<string>; \
         DEFINE FIELD example ON tag TYPE option<string>; \
         DEFINE FIELD hint ON tag TYPE string | null;",
    )
    .await?;
    db.check_schema().await?;
    // `example` has no `type:`, so it is a text column too.
    let vista = db.vista_factory().from_yaml(
        r#"
name: tag
columns:
  id: { type: thing, flags: [id] }
  icon: { type: string }
  example: {}
  hint: { type: string }
"#,
    )?;
    let null = || CborValue::Null;
    vista
        .insert_value(
            "a",
            &record(vec![
                ("icon", text("star")),
                ("example", null()),
                ("hint", text("x")),
            ]),
        )
        .await?;
    vista
        .patch_value(
            "a",
            &record(vec![
                ("icon", null()),
                ("example", text("")),
                ("hint", null()),
            ]),
        )
        .await?;

    let stored = db
        .execute(&surreal_expr!(
            "RETURN [tag:a.icon = NONE, tag:a.example = '', tag:a.hint = NULL]"
        ))
        .await?;
    assert_eq!(
        stored.into_value(),
        CborValue::Array(vec![CborValue::Bool(true); 3])
    );
    Ok(())
}

/// Every type in the YAML vocabulary loads, and a row read and written back
/// unchanged stays unchanged.
#[tokio::test]
async fn a_row_of_every_declared_type_round_trips() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "CREATE kinds:a SET n = 4, f = 1.5, b = true, s = 'x', d = d'2026-12-10T00:00:00Z', \
         ts = d'2026-12-10T10:00:00.5Z', t = '10:30:00', dur = 1h30m, size = 2048, \
         amount = 10.50dec, who = login:bob, rec = login:ann;",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: kinds
columns:
  id: { type: thing, flags: [id] }
  n: { type: int }
  f: { type: float }
  b: { type: bool }
  s: { type: string }
  d: { type: date }
  ts: { type: datetime }
  t: { type: time }
  dur: { type: duration }
  size: { type: bytes }
  amount: { type: decimal }
  who: { type: string, references: login }
  rec: { type: record }
"#,
    )?;
    check_round_trip(&vista, "kinds:a".to_string()).await;

    vista
        .patch_value(
            "a",
            &record(vec![("t", text("09:15")), ("dur", text("1500ms"))]),
        )
        .await?;
    let patched = vista.get_value("a").await?.expect("patched");
    assert_eq!(
        patched.get("t"),
        Some(&CborValue::Tag(TAG_TIME, Box::new(text("09:15:00.000000"))))
    );
    let millis = |n| temporal::duration(&TimeDelta::milliseconds(n));
    assert_eq!(patched.get("dur"), Some(&millis(1500)));

    // A set narrowed by a duration takes back the row it returned, and the
    // same length written another way.
    let duration = |s: &str| CborValue::Tag(13, Box::new(text(s)));
    let mut narrowed = vista.clone();
    narrowed.add_condition("dur", FilterOp::Eq, text("1500ms"))?;
    let row = narrowed.get_value("a").await?.expect("in the set");
    narrowed
        .patch_value("a", &record(vec![("dur", row["dur"].clone())]))
        .await?;
    narrowed
        .patch_value("a", &record(vec![("dur", duration("1s500ms"))]))
        .await?;

    // A cleared form field keeps its tag over empty text: no value.
    let cleared = |tag| CborValue::Tag(tag, Box::new(text("")));
    vista
        .patch_value(
            "a",
            &record(vec![("dur", cleared(13)), ("amount", cleared(10))]),
        )
        .await?;
    let row = vista.get_value("a").await?.expect("cleared");
    assert_eq!(row["dur"], CborValue::Null);
    assert!(
        matches!(row.get("amount"), None | Some(CborValue::Tag(6, _))),
        "{:?}",
        row.get("amount")
    );
    // As a condition it is an empty text, not "has no value".
    let mut empty = vista.clone();
    empty.add_condition("dur", FilterOp::Eq, cleared(13))?;
    assert_eq!(empty.count().await?, 0);
    Ok(())
}

/// Durations inside a column of another type, or one without a type, are the
/// same on both ways as in a `duration` column, and one SurrealDB can't hold
/// is refused naming the column.
#[tokio::test]
async fn nested_and_undeclared_durations_travel_in_the_carrier_form() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "CREATE task:a SET plain = 1h30m, meta = { steps: [45m, { took: 1y }] }; \
         CREATE task:b SET plain = 400000000000y",
    )
    .await?;
    let vista = db.vista_factory().from_yaml(
        "name: task\ncolumns:\n  id: { type: thing, flags: [id] }\n  plain: {}\n  \
         meta: { type: json }\n",
    )?;
    let minutes = |n| temporal::duration(&TimeDelta::minutes(n));
    let meta = |first, second| {
        CborValue::Map(vec![(
            text("steps"),
            CborValue::Array(vec![first, CborValue::Map(vec![(text("took"), second)])]),
        )])
    };
    let read = vista.get_value("a").await?.expect("seeded");
    assert_eq!(read["plain"], minutes(90));
    assert_eq!(read["meta"], meta(minutes(45), minutes(365 * 1440)));

    let changed = record(vec![
        ("plain", minutes(5)),
        ("meta", meta(minutes(1), minutes(2))),
    ]);
    let patched = vista.patch_value("a", &changed).await?;
    assert_eq!(patched["meta"], changed["meta"]);
    let native = db
        .execute(&surreal_expr!(
            "RETURN task:a.plain = 5m AND task:a.meta.steps = [1m, { took: 2m }]"
        ))
        .await?;
    assert_eq!(native.into_value(), CborValue::Bool(true));

    // A range (tags 49 to 51) and a set (56) hold them inside a tag.
    let tag = |tag, inner| CborValue::Tag(tag, Box::new(inner));
    let range = |from, to| {
        let bounds = vec![tag(50, minutes(from)), tag(51, minutes(to))];
        tag(49, CborValue::Array(bounds))
    };
    define(
        &db,
        "UPDATE task:a SET plain = 1h..2h, meta = <set<duration>> [1h, 2h]",
    )
    .await?;
    let read = vista.get_value("a").await?.expect("seeded");
    assert_eq!(read["plain"], range(60, 120));
    assert_eq!(
        read["meta"],
        tag(56, CborValue::Array(vec![minutes(60), minutes(120)]))
    );
    let set = tag(56, CborValue::Array(vec![minutes(5), minutes(6)]));
    for value in [range(5, 6), set] {
        let changed = record(vec![("plain", value)]);
        let patched = vista.patch_value("a", &changed).await?;
        assert_eq!(patched["plain"], changed["plain"]);
    }
    let native = db
        .execute(&surreal_expr!(
            "RETURN task:a.plain = <set<duration>> [5m, 6m]"
        ))
        .await?;
    assert_eq!(native.into_value(), CborValue::Bool(true));

    let err = vista
        .patch_value("a", &record(vec![("meta", meta(minutes(1), minutes(-5)))]))
        .await
        .expect_err("a negative duration");
    assert!(err.is_invalid_value(), "{err:?}");
    assert!(err.to_string().contains("`meta`: -5m is negative"), "{err}");
    let err = vista.get_value("b").await.expect_err("too long");
    assert!(
        err.to_string()
            .contains("`plain` of `task` holds 12614400000000000000s"),
        "{err}"
    );
    Ok(())
}

/// A duration in a typed Rust condition, from a table declaring either Rust
/// type, and in a native one. A negative one is refused before the query.
#[tokio::test]
async fn a_native_condition_binds_a_duration() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "CREATE task:a SET len = 45m; CREATE task:b SET len = 2h; CREATE task:c SET len = 10h",
    )
    .await?;
    let (short, two) = (TimeDelta::minutes(45), Duration::from_secs(7200));
    let table = |column: &str| {
        let table = Table::<SurrealDB, EmptyEntity>::new("task", db.clone()).with_id_column("id");
        match column {
            "std" => table.with_column_of::<Duration>("len"),
            _ => table.with_column_of::<Option<TimeDelta>>("len"),
        }
    };
    let carrier = AnySurrealType::from(temporal::duration(&short));
    for conditions in [
        [
            table("chrono")["len"].gt(short),
            table("std")["len"].lte(two),
        ],
        [
            surreal_expr!("len > {}", carrier),
            surreal_expr!("len <= {}", two),
        ],
    ] {
        for column in ["chrono", "std"] {
            let mut table = table(column);
            for condition in &conditions {
                table.add_condition(condition.clone());
            }
            let rows = table.list_values().await?;
            let ids: Vec<String> = rows.keys().map(|id| id.to_string()).collect();
            assert_eq!(ids, ["task:b"], "{column}");
            let (_, row) = rows.first().expect("one row");
            assert_eq!(row["len"].try_get::<Duration>(), Some(two));
            assert_eq!(row["len"].try_get::<TimeDelta>(), Some(TimeDelta::hours(2)));
        }
    }

    // The same column in a rule script.
    #[cfg(feature = "rhai")]
    let ruled = async |column: &str, script: &str| -> vantage_core::Result<Vec<String>> {
        use vantage_rhai::{Env, Host, Limits, rhai::Dynamic};
        use vantage_surrealdb::{thing::Thing, types::SurrealType};
        use vantage_table::rule::{RuleCodec, TableRuleTarget};
        use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

        let table = table(column)
            .with_column_of::<TimeDelta>("twice")
            .with_expression("twice", |_| surreal_expr!("len + len"));
        let codec = RuleCodec {
            to_cbor: AnySurrealType::into_value,
            from_cbor: AnySurrealType::from,
            id_cbor: Thing::to_cbor,
        };
        let target = TableRuleTarget::new(table, codec);
        let host = Host::builder(Limits::background())
            .vocab_fn(register_rule_vocab)
            .vocab_fn(vantage_surrealdb::vista::register_rule_conditions)
            .build();
        let env = Env::new().var("two", Dynamic::from(TimeDelta::hours(2)));
        let handle = RuleHandle::new(Box::new(target.clone()));
        eval_rule_script(&host, script, env, &handle)
            .map_err(|e| vantage_core::error!(format!("{e:?}")))?;
        let rows = target.into_table().list_values().await?;
        let mut ids: Vec<String> = rows.keys().map(|id| id.to_string()).collect();
        ids.sort();
        Ok(ids)
    };
    #[cfg(feature = "rhai")]
    for column in ["chrono", "std"] {
        for (script, wanted) in [
            (r#"table.where("len", "120m")"#, vec!["task:b"]),
            (r#"table.where("len", two)"#, vec!["task:b"]),
            (
                r#"table.where("len", "in", ["120m", "45m"])"#,
                vec!["task:a", "task:b"],
            ),
            (
                r#"table.where("len", "in", [two, "600m"])"#,
                vec!["task:b", "task:c"],
            ),
            (r#"table.where("len", "is", "120m")"#, vec!["task:b"]),
            (
                r#"table.where("len", "is_not", two)"#,
                vec!["task:a", "task:c"],
            ),
            (r#"table.where("twice", "240m")"#, vec!["task:b"]),
            (r#"table.where("twice", two + two)"#, vec!["task:b"]),
        ] {
            assert_eq!(ruled(column, script).await?, wanted, "{column}: {script}");
        }
        for script in [
            r#"table.where("len", 90)"#,
            r#"table.where("len", "in", [two, 90])"#,
        ] {
            let err = ruled(column, script).await.expect_err(script).to_string();
            assert!(
                err.contains("`len`: `90` isn't a duration"),
                "{column}: {script}: {err}"
            );
        }
        for script in [
            r#"table.where("len", "in", [two, ""])"#,
            r#"table.where("len", "in", [#{}.nosuch])"#,
        ] {
            let err = ruled(column, script).await.expect_err(script).to_string();
            assert!(
                err.contains("where(len): the value is empty"),
                "{column}: {script}: {err}"
            );
        }
    }

    let mut table = table("chrono");
    table.add_condition(table["len"].gt(-short));
    let err = table.list_values().await.expect_err("a negative duration");
    assert!(err.is_invalid_value(), "{err:?}");
    assert!(err.to_string().contains("-45m is negative"), "{err}");
    Ok(())
}

/// `check_schema` reads each `DEFINE FIELD` type; a YAML column whose type
/// disagrees comes back as a `SchemaMismatch` naming both, and a field that
/// can't hold `NONE` is reported for a typed column. Nothing is reported
/// before the check ran.
#[tokio::test]
async fn schema_mismatches_name_the_disagreeing_columns() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE loan SCHEMAFULL; \
         DEFINE FIELD due_date ON loan TYPE datetime; \
         DEFINE FIELD funded_at ON loan TYPE option<datetime>; \
         DEFINE FIELD closed_at ON loan TYPE null | datetime; \
         DEFINE FIELD borrower ON loan TYPE record<client>; \
         DEFINE FIELD lender ON loan TYPE option<record<client>>; \
         DEFINE FIELD amount ON loan TYPE decimal; \
         DEFINE FIELD note ON loan TYPE string; \
         DEFINE FIELD owner ON loan TYPE string; \
         DEFINE FIELD opened_at ON loan TYPE string;",
    )
    .await?;
    let spec = serde_yaml_ng::from_str(
        r#"
name: loan
columns:
  id: { type: thing, flags: [id] }
  due_date: { type: string }
  funded_at: { type: timestamp }
  closed_at: { type: timestamp }
  borrower: { type: string }
  lender: { type: string, references: client }
  amount: { type: decimal }
  note: { type: int }
  owner: { type: string, references: client }
  opened_at: { type: timestamp }
  extra: { type: string }
"#,
    )?;
    let factory = db.vista_factory();
    let table = factory.table_from_spec(&spec)?;
    assert!(db.schema_mismatches(&table).is_empty(), "not checked yet");

    db.check_schema().await?;
    let mismatches = db.schema_mismatches(&table);
    let hint_of = |column: &str| {
        mismatches
            .iter()
            .find(|m| m.column == column)
            .map(|m| m.hint.clone())
            .unwrap_or_default()
    };
    // A field still holding text gets the SurrealQL that converts it.
    assert!(
        hint_of("owner").contains(
            "DEFINE FIELD OVERWRITE owner ON loan TYPE record<client>; \
             UPDATE loan SET owner = IF string::contains(<string> owner, ':') THEN type::record(owner) \
             ELSE type::record('client', owner) END WHERE type::is_string(owner);"
        ),
        "{}",
        hint_of("owner")
    );
    assert!(
        hint_of("owner").ends_with("or remove `references:` to keep text"),
        "{}",
        hint_of("owner")
    );
    assert!(
        hint_of("opened_at").contains(
            "DEFINE FIELD OVERWRITE opened_at ON loan TYPE datetime; \
             UPDATE loan SET opened_at = type::datetime(opened_at) \
             WHERE type::is_string(opened_at);"
        ),
        "{}",
        hint_of("opened_at")
    );
    let mut found: Vec<(String, String, String)> = mismatches
        .into_iter()
        .map(|m| {
            assert_eq!(m.table, "loan");
            assert!(!m.hint.is_empty(), "{m:?}");
            (m.column, m.declared, m.stored)
        })
        .collect();
    found.sort();
    let expected = [
        ("borrower", "string", "record<client>"),
        ("closed_at", "timestamp", "null | datetime"),
        ("due_date", "string", "datetime"),
        ("note", "int", "string"),
        ("opened_at", "timestamp", "string"),
        ("owner", "references: client", "string"),
    ];
    let expected: Vec<(String, String, String)> = expected
        .iter()
        .map(|(c, d, s)| (c.to_string(), d.to_string(), s.to_string()))
        .collect();
    assert_eq!(found, expected);
    let _ = factory.build_from_spec(spec)?;
    Ok(())
}

/// A write SurrealDB refuses on a field the schema check flagged names the
/// column and the mismatch, the database's own words kept underneath.
#[tokio::test]
async fn write_refused_by_a_flagged_field_names_the_mismatch() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE loan SCHEMAFULL; DEFINE FIELD note ON loan TYPE string;",
    )
    .await?;
    db.check_schema().await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: loan
columns:
  id: { type: thing, flags: [id] }
  note: { type: int }
"#,
    )?;
    let five = record(vec![("note", CborValue::Integer(5.into()))]);
    let err = vista.insert_value("a", &five).await.expect_err("refused");
    let shown = format!("{err:?}");
    assert!(
        err.to_string()
            .contains("column `loan.note` is declared `int` but the field is `string`"),
        "{shown}"
    );
    assert!(shown.contains("Couldn't coerce"), "{shown}");
    Ok(())
}

/// Reporting mismatches builds each has-one target, and that build may read
/// the schema check again (a roll-up injected on the target asks whether its
/// link is a reference). The report must not hold the schema while it does.
#[tokio::test]
async fn schema_mismatches_build_a_has_one_target_that_reads_the_schema() -> TestResult {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE client SCHEMAFULL; \
         DEFINE FIELD name ON client TYPE string; \
         DEFINE TABLE loan SCHEMAFULL; \
         DEFINE FIELD client ON loan TYPE record<client>; \
         DEFINE FIELD amount ON loan TYPE decimal;",
    )
    .await?;
    db.check_schema().await?;
    let loan: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: loan
columns:
  id: { type: thing, flags: [id] }
  client: { type: string, references: client }
  amount: { type: decimal }
"#,
    )?;
    let client: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: client
columns:
  id: { type: thing, flags: [id] }
  name: { type: string }
references:
  loans: { table: loan, kind: has_many, foreign_key: client }
"#,
    )?;
    let specs = [("loan", loan.clone()), ("client", client)];
    let resolver: Arc<dyn SpecResolver<SurrealVistaSpec>> = Arc::new(move |name: &str| {
        specs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, spec)| spec.clone())
    });
    let injector: TableInjector<SurrealDB> = Arc::new(|cx, table| {
        if cx.key == "client" && matches!(cx.kind, BuildKind::Reference { .. }) {
            *table = table
                .clone()
                .with_rollup("loans", "loans", RollupOp::Count, None, None)?;
        }
        Ok(())
    });
    let factory = db
        .vista_factory()
        .with_resolver(resolver)
        .with_injector(injector);

    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let table = factory.table_from_spec(&loan).map(|table| {
            let mismatches = db.schema_mismatches(&table);
            (factory.build_from_spec(loan).is_ok(), mismatches)
        });
        let _ = done.send(table.map_err(|e| e.to_string()));
    });
    let (built, mismatches) = finished
        .recv_timeout(Duration::from_secs(3))
        .expect("schema_mismatches deadlocked on the schema lock")?;
    assert!(built);
    assert!(mismatches.is_empty(), "{mismatches:?}");
    Ok(())
}
