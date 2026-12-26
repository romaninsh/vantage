//! Roll-up columns: `<~` over a `REFERENCE` link, a correlated `$parent`
//! subquery (and a warning) over a plain one, with the same numbers.
//!
//! Each test seeds its own database:
//! - invoice:one has lines a (net 10), b (net 6, void), d (no net) and x (net 2);
//! - invoice:two has line c (net 7); line x also links it, through `credit`;
//! - invoice:three has no lines.

use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value as JsonValue, json};
use surreal_client::SurrealConnection;
use uuid::Uuid;
use vantage_dataset::traits::ReadableValueSet;
use vantage_expressions::traits::selectable::Selectable;
use vantage_expressions::{ExprDataSource, Expressive};
use vantage_surrealdb::SurrealSelect;
use vantage_surrealdb::surreal_expr;
use vantage_surrealdb::surrealdb::SurrealDB;
use vantage_surrealdb::vista::spec::SurrealVistaSpec;
use vantage_table::column::core::Column;
use vantage_table::pagination::Pagination;
use vantage_table::sorting::SortDirection;
use vantage_table::table::{Aggregate, RelationQuery, RollupOp, Table};
use vantage_table::traits::table_expr_source::TableExprSource;
use vantage_types::EmptyEntity;
use vantage_vista::SpecResolver;

fn surreal_dsn(database: &str) -> String {
    let base = std::env::var("SURREALDB_URL")
        .unwrap_or_else(|_| "cbor://root:root@localhost:8000/bakery/v2".to_string());
    let (prefix, _) = base.rsplit_once('/').unwrap_or((&base, ""));
    format!("{}/{}", prefix, database)
}

/// A fresh database with the seed, its links declared `REFERENCE` or not,
/// and the schema checked.
async fn seeded(reference: bool) -> SurrealDB {
    seeded_with(reference, reference).await
}

/// [`seeded`] with `line.invoice` and `line.credit` each declared
/// `REFERENCE` or not.
async fn seeded_with(invoice: bool, credit: bool) -> SurrealDB {
    let database = format!("rollup_{}", Uuid::new_v4().simple());
    let client = SurrealConnection::dsn(surreal_dsn(&database))
        .expect("Invalid SURREALDB_URL DSN")
        .connect()
        .await
        .expect("Failed to connect to SurrealDB");
    let db = SurrealDB::new(client);
    let reference = |on: bool| if on { " REFERENCE" } else { "" };
    let (invoice, credit) = (reference(invoice), reference(credit));
    let schema = format!(
        "DEFINE TABLE invoice SCHEMALESS; DEFINE TABLE line SCHEMALESS; \
         DEFINE FIELD invoice ON line TYPE option<record<invoice>>{invoice}; \
         DEFINE FIELD credit ON line TYPE option<record<invoice>>{credit}; \
         CREATE invoice:one, invoice:two, invoice:three; \
         CREATE line:a SET invoice = invoice:one, net = 10, void = false; \
         CREATE line:b SET invoice = invoice:one, net = 6, void = true; \
         CREATE line:d SET invoice = invoice:one, void = false; \
         CREATE line:x SET invoice = invoice:one, credit = invoice:two, net = 2, void = false; \
         CREATE line:c SET invoice = invoice:two, net = 7, void = false;"
    );
    for statement in schema.split("; ") {
        db.execute(&surreal_expr!(statement)).await.unwrap();
    }
    db.check_schema().await.unwrap();
    db
}

fn line_table(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
    Table::new("line", db)
        .with_id_column("id")
        .with_column_of::<i64>("net")
        .with_column_of::<bool>("void")
}

/// Every invoice with one roll-up column per op over its lines, the
/// non-void ones when `only_live`.
fn invoices(db: SurrealDB, only_live: bool) -> Table<SurrealDB, EmptyEntity> {
    let ops = [
        ("lines", RollupOp::Count, None),
        ("total", RollupOp::Sum, Some("net")),
        ("cheapest", RollupOp::Min, Some("net")),
        ("dearest", RollupOp::Max, Some("net")),
        ("average", RollupOp::Avg, Some("net")),
    ];
    let invoices = Table::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", line_table);
    ops.into_iter()
        .fold(invoices, |invoices, (name, op, column)| {
            let condition = only_live.then(|| surreal_expr!("void = {}", false));
            invoices
                .with_rollup(name, "lines", op, column, condition)
                .unwrap()
        })
}

/// Each invoice's roll-ups, by id.
async fn rollups(invoices: &Table<SurrealDB, EmptyEntity>) -> JsonValue {
    let rows = invoices.list_values().await.unwrap();
    let mut out = serde_json::Map::new();
    for (id, row) in rows {
        let get = |name: &str| {
            row.get(name)
                .cloned()
                .map_or(JsonValue::Null, JsonValue::from)
        };
        out.insert(
            id.to_string(),
            json!([
                get("lines"),
                get("total"),
                get("cheapest"),
                get("dearest"),
                get("average")
            ]),
        );
    }
    JsonValue::Object(out)
}

/// `[count, sum, min, max, avg]` per invoice, worked out by hand.
fn expected(only_live: bool) -> JsonValue {
    let first = if only_live {
        json!([3, 12, 2, 10, 6.0])
    } else {
        json!([4, 18, 2, 10, 6.0])
    };
    json!({
        "invoice:one": first,
        "invoice:two": [1, 7, 7, 7, 7.0],
        "invoice:three": [0, 0, null, null, null],
    })
}

/// The warnings logged while `build` runs.
fn warnings_during<R>(build: impl FnOnce() -> R) -> (R, String) {
    #[derive(Clone)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);
    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buffer = Buffer(Arc::default());
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let built = tracing::subscriber::with_default(subscriber, build);
    let logged = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    (built, logged)
}

#[tokio::test]
async fn rollups_over_a_reference_link_read_through_record_references() {
    let db = seeded(true).await;
    for only_live in [false, true] {
        let (table, warnings) = warnings_during(|| invoices(db.clone(), only_live));
        assert_eq!(warnings, "");
        assert_eq!(
            rollups(&table).await,
            expected(only_live),
            "only_live={only_live}"
        );
    }

    let total = Table::<SurrealDB, EmptyEntity>::new("invoice", db.clone())
        .with_many("lines", "invoice", line_table)
        .with_rollup(
            "total",
            "lines",
            RollupOp::Sum,
            Some("net"),
            Some(surreal_expr!("void = {}", false)),
        )
        .unwrap();
    // `line` holds two `REFERENCE` fields, so `<~line` would mix them: the
    // roll-up reads through `$parent`.
    assert_eq!(
        total.select().preview(),
        "SELECT (math::sum((SELECT VALUE net FROM line WHERE invoice = $parent.id \
         AND void = false AND net != NONE AND net != NULL))) AS total FROM invoice"
    );
}

#[tokio::test]
async fn rollup_over_a_single_reference_link_uses_bare_lookup() {
    let db = seeded_with(true, false).await;
    for only_live in [false, true] {
        let (table, warnings) = warnings_during(|| invoices(db.clone(), only_live));
        assert_eq!(warnings, "");
        assert_eq!(
            rollups(&table).await,
            expected(only_live),
            "only_live={only_live}"
        );
    }

    let total = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_many("lines", "invoice", line_table)
        .with_rollup(
            "total",
            "lines",
            RollupOp::Sum,
            Some("net"),
            Some(surreal_expr!("void = {}", false)),
        )
        .unwrap();
    assert_eq!(
        total.select().preview(),
        "SELECT (math::sum(<~line[WHERE void = false AND net != NONE \
         AND net != NULL].net)) AS total FROM invoice"
    );
}

/// A query-sourced child aliased like the stored table keeps its own rows:
/// `<~line` would read every line, void ones included.
#[tokio::test]
async fn rollup_over_a_query_sourced_child_keeps_its_query() {
    let db = seeded(true).await;
    fn live_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        let mut select = SurrealSelect::new();
        select.add_source("line", None);
        select.add_where_condition(surreal_expr!("void = {}", false));
        Table::from_select(db, "line", select)
            .with_id_column("id")
            .with_column_of::<i64>("net")
    }
    let table = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", live_lines)
        .with_rollup("lines", "lines", RollupOp::Count, None, None)
        .unwrap();
    let counts = rollups(&table).await;
    assert_eq!(
        [&counts["invoice:one"][0], &counts["invoice:two"][0]],
        [&json!(3), &json!(1)]
    );
}

/// The error a roll-up gives when its column is read, from each way in: the
/// check a factory runs on a finished table, the select, and the read.
async fn query_time_error(table: &Table<SurrealDB, EmptyEntity>) -> String {
    let checked = table.check_expressions().unwrap_err();
    let selected = table.try_select().unwrap_err();
    let read = table.list_values().await.unwrap_err();
    assert_eq!(checked.message(), selected.message());
    assert_eq!(checked.message(), read.message());
    read.message().to_string()
}

/// A computed child column is aggregated by its expression, read through a
/// sub-select.
#[tokio::test]
async fn rollup_over_a_computed_child_column_aggregates_the_expression() {
    let db = seeded(true).await;
    fn doubled_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        line_table(db).with_expression("net", |_| surreal_expr!("(net ?? 0) * 2"))
    }
    let table = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", doubled_lines)
        .with_rollup("total", "lines", RollupOp::Sum, Some("net"), None)
        .unwrap();
    assert_eq!(
        read(&table, "total").await,
        json!({"invoice:one": 36, "invoice:two": 14, "invoice:three": 0})
    );
}

/// Roll-ups of a duration, over a `REFERENCE` link and a plain one: exact past
/// 292 years, where nanoseconds leave `i64`, and past 104 days, where they
/// leave a float; a sum over no rows is zero. The limited ones read through an
/// ordered sub-select. One length is stored as text, which SurrealDB sorts
/// before every duration; text it can't read is an error, not a total. Empty
/// text is no value.
#[tokio::test]
async fn rollups_of_a_duration_are_exact() {
    fn timed_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        line_table(db).with_column_of::<chrono::TimeDelta>("len")
    }
    const YEAR: i64 = 365 * 24;
    for reference in [true, false] {
        let db = seeded_with(reference, false).await;
        for statement in [
            "UPDATE line:a SET len = 290y1ns",
            "UPDATE line:b SET len = 290y1ns",
            "UPDATE line:x SET len = '60m'",
            "UPDATE line:d SET len = NULL",
            "CREATE line:e SET invoice = invoice:one, len = ''",
            "CREATE line:f SET invoice = invoice:three, len = ''",
            "UPDATE line:c SET len = 200d1ns",
        ] {
            db.execute(&surreal_expr!(statement)).await.unwrap();
        }
        let ops = [
            ("total", RollupOp::Sum),
            ("average", RollupOp::Avg),
            ("least", RollupOp::Min),
            ("most", RollupOp::Max),
        ];
        let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", db.clone())
            .with_id_column("id")
            .with_many("lines", "invoice", timed_lines);
        let related = invoices.clone();
        let invoices = ops.into_iter().fold(invoices, |invoices, (name, op)| {
            invoices
                .with_rollup(name, "lines", op, Some("len"), None)
                .unwrap()
        });
        let invoices = invoices
            .with_relation_column(
                "two_longest",
                RelationQuery::new("lines")
                    .with_order("len", SortDirection::Descending)
                    .with_limit(2),
                Aggregate::Sum("len".into()),
            )
            .unwrap();
        // 580 years, an hour and 2 ns over three lines: 1693600 hours, 20
        // minutes, and 2/3 ns, which rounds to one.
        let hours = |n: i64, rest: &str| json!(format!("PT{n}H{rest}"));
        for (column, one, two, none) in [
            (
                "total",
                hours(580 * YEAR + 1, "0.000000002S"),
                hours(4800, "0.000000001S"),
                json!("PT0S"),
            ),
            (
                "average",
                hours(1_693_600, "20M0.000000001S"),
                hours(4800, "0.000000001S"),
                JsonValue::Null,
            ),
            (
                "least",
                json!("PT1H"),
                hours(4800, "0.000000001S"),
                JsonValue::Null,
            ),
            (
                "most",
                hours(290 * YEAR, "0.000000001S"),
                hours(4800, "0.000000001S"),
                JsonValue::Null,
            ),
            (
                "two_longest",
                hours(580 * YEAR, "0.000000002S"),
                hours(4800, "0.000000001S"),
                json!("PT0S"),
            ),
        ] {
            assert_eq!(
                read(&invoices, column).await,
                json!({"invoice:one": one, "invoice:two": two, "invoice:three": none}),
                "{column}, reference={reference}"
            );
        }

        // The other ways to a total: a relation column over invoice:one, and
        // the lines' own totals.
        let lines = timed_lines(db.clone());
        let len = &lines["len"];
        let typed = Column::<chrono::TimeDelta>::new("len");
        let sum = hours(580 * YEAR + 4801, "0.000000003S");
        let least = json!("PT1H");
        let most = hours(290 * YEAR, "0.000000001S");
        for (got, expected) in [
            (lines.get_sum(len).await.unwrap(), &sum),
            (lines.get_min(len).await.unwrap(), &least),
            (lines.get_max(len).await.unwrap(), &most),
            (
                db.execute(&db.get_table_sum_expr(&lines, &typed).expr())
                    .await
                    .unwrap(),
                &sum,
            ),
            (
                db.execute(&db.get_table_min_expr(&lines, &typed).expr())
                    .await
                    .unwrap(),
                &least,
            ),
            (
                db.execute(&db.get_table_max_expr(&lines, &typed).expr())
                    .await
                    .unwrap(),
                &most,
            ),
        ] {
            assert_eq!(&JsonValue::from(got), expected);
        }
        let column = |aggregate| {
            let q = RelationQuery::new("lines").with_limit(9);
            let table = related.clone();
            table.with_relation_column("t", q, aggregate).unwrap()
        };
        for (aggregate, expected) in [
            (
                Aggregate::Sum("len".into()),
                hours(580 * YEAR + 1, "0.000000002S"),
            ),
            (
                Aggregate::Avg("len".into()),
                hours(1_693_600, "20M0.000000001S"),
            ),
            (Aggregate::Min("len".into()), least.clone()),
            (Aggregate::Max("len".into()), most.clone()),
        ] {
            assert_eq!(read(&column(aggregate), "t").await["invoice:one"], expected);
        }
        #[cfg(feature = "rhai")]
        for (op, expected) in [
            ("sum", &sum),
            ("avg", &hours(1_271_400, "15M0.000000001S")),
            ("min", &least),
            ("max", &most),
        ] {
            use vantage_surrealdb::vista::rhai_source::eval_column_expr;
            for (script, expected) in [
                (format!("table.{op}(\"len\")"), expected),
                (
                    format!("table.ref(\"lines\").where(\"void\", true).{op}(\"len\")"),
                    &most,
                ),
            ] {
                let table = match script.contains("ref(") {
                    true => related.clone(),
                    false => lines.clone(),
                };
                let env = vantage_rhai::Env::new();
                let expr = eval_column_expr(&script, Some(table.clone()), env).unwrap();
                let table = table.with_expression("t", move |_| expr.clone());
                let got = read(&table, "t").await;
                let row = got.get("invoice:one").or(got.get("line:a")).unwrap();
                assert_eq!(row, expected, "{script}");
            }
        }

        db.execute(&surreal_expr!("UPDATE line:x SET len = 'PT45M'"))
            .await
            .unwrap();
        for op in ["total", "average", "least", "most"] {
            let mut one = invoices.clone();
            for other in ["total", "average", "least", "most", "two_longest"] {
                if other != op {
                    one.remove_column(other).unwrap();
                }
            }
            let err = one.list_values().await.expect_err(op).to_string();
            assert!(err.contains("PT45M"), "{op}: {err}");
        }
        for err in [
            lines.get_sum(len).await.unwrap_err(),
            lines.get_min(len).await.unwrap_err(),
            lines.get_max(len).await.unwrap_err(),
        ] {
            assert!(err.to_string().contains("PT45M"), "{err}");
        }
    }
}

/// Nanoseconds added up whole pass SurrealDB's decimal at six long durations,
/// which stops the server, so this reads the queries instead of running them:
/// every way to a total adds seconds and leftover nanoseconds apart. The two
/// lengths it does add are too long together, and safe in either form.
#[tokio::test]
async fn a_total_of_long_durations_cannot_stop_the_server() {
    fn timed_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        line_table(db).with_column_of::<chrono::TimeDelta>("len")
    }
    let db = seeded(true).await;
    let lines = timed_lines(db.clone());
    let len = &lines["len"];
    let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", db.clone())
        .with_id_column("id")
        .with_many("lines", "invoice", timed_lines);
    let rolled = |op| {
        let table = invoices.clone();
        table
            .with_rollup("t", "lines", op, Some("len"), None)
            .unwrap()
    };
    let related = |aggregate| {
        let (table, q) = (invoices.clone(), RelationQuery::new("lines").with_limit(9));
        table.with_relation_column("t", q, aggregate).unwrap()
    };
    #[cfg_attr(not(feature = "rhai"), allow(unused_mut))]
    let mut queries = vec![
        rolled(RollupOp::Sum).select().preview(),
        rolled(RollupOp::Avg).select().preview(),
        related(Aggregate::Sum("len".into())).select().preview(),
        related(Aggregate::Avg("len".into())).select().preview(),
        db.get_table_sum_expr(&lines, &Column::<chrono::TimeDelta>::new("len"))
            .expr()
            .preview(),
    ];
    #[cfg(feature = "rhai")]
    for script in [r#"table.sum("len")"#, r#"table.avg("len")"#] {
        use vantage_surrealdb::vista::rhai_source::eval_column_expr;
        let env = vantage_rhai::Env::new();
        let total = eval_column_expr(script, Some(lines.clone()), env).unwrap();
        queries.push(total.preview());
    }
    for query in queries {
        let nanos: Vec<&str> = query.split("duration::nanos($v)").skip(1).collect();
        assert!(!nanos.is_empty(), "{query}");
        for rest in nanos {
            assert!(rest.starts_with(" % 1000000000"), "{query}");
        }
    }

    db.execute(&surreal_expr!(
        "UPDATE line:a, line:b SET len = 290000000000y"
    ))
    .await
    .unwrap();
    for err in [
        lines.get_sum(len).await.unwrap_err(),
        rolled(RollupOp::Sum).list_values().await.unwrap_err(),
    ] {
        assert!(
            err.to_string().contains("total of `len` is"),
            "{err} / {err:?}"
        );
    }
    let err = lines.get_max(len).await.unwrap_err();
    assert!(err.to_string().contains("total of `len` is"), "{err}");
}

/// Column `column` of every row, by id.
async fn read(table: &Table<SurrealDB, EmptyEntity>, column: &str) -> JsonValue {
    let rows = table.list_values().await.unwrap();
    let out: serde_json::Map<String, JsonValue> = rows
        .into_iter()
        .map(|(id, row)| {
            let value = row
                .get(column)
                .cloned()
                .map_or(JsonValue::Null, JsonValue::from);
            (id.to_string(), value)
        })
        .collect();
    JsonValue::Object(out)
}

/// Invoices with `aggregate` over their lines that carry a net, as `name`.
fn with_relation(
    db: SurrealDB,
    q: RelationQuery<vantage_surrealdb::Expr>,
    aggregate: Aggregate,
) -> Table<SurrealDB, EmptyEntity> {
    Table::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", line_table)
        .with_relation_column(
            "r",
            q.with_condition(surreal_expr!("net != NONE")),
            aggregate,
        )
        .unwrap()
}

/// `table.ref(…)` in a script builds the expression the Rust API does.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn surreal_rhai_relation_chain_reads_values() {
    use vantage_surrealdb::vista::rhai_source::eval_column_expr;
    let db = seeded(true).await;
    let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", line_table);
    let expr = eval_column_expr(
        r#"table.ref("lines").where("void", false).count()"#,
        Some(invoices.clone()),
        vantage_rhai::Env::new(),
    )
    .unwrap();
    let invoices = invoices.with_expression("live", move |_| expr.clone());
    assert_eq!(
        read(&invoices, "live").await,
        json!({"invoice:one": 3, "invoice:two": 1, "invoice:three": 0})
    );
}

/// A duration column in a script's relation takes a `Duration` and text, and
/// refuses a bare number, which every row would compare as unequal to.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn a_relation_narrows_by_a_duration() {
    use vantage_surrealdb::vista::rhai_source::eval_column_expr;
    fn timed_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        line_table(db).with_column_of::<chrono::TimeDelta>("len")
    }
    let db = seeded(true).await;
    db.execute(&surreal_expr!("UPDATE line:a, line:c SET len = 2h"))
        .await
        .unwrap();
    let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice", timed_lines);
    let two = vantage_rhai::rhai::Dynamic::from(chrono::TimeDelta::hours(2));
    let count = |script: &str| {
        let env = vantage_rhai::Env::new().var("two", two.clone());
        eval_column_expr(script, Some(invoices.clone()), env)
    };
    for script in [
        r#"table.ref("lines").where("len", two).count()"#,
        r#"table.ref("lines").where("len", "120m").count()"#,
        r#"table.ref("lines").where(surreal::ident("len") >= two).count()"#,
    ] {
        let expr = count(script).unwrap();
        let invoices = invoices.clone().with_expression("n", move |_| expr.clone());
        assert_eq!(
            read(&invoices, "n").await,
            json!({"invoice:one": 1, "invoice:two": 1, "invoice:three": 0}),
            "{script}"
        );
    }
    let err = count(r#"table.ref("lines").where("len", 90).count()"#).unwrap_err();
    assert!(
        err.to_string().contains("`len`: `90` isn't a duration"),
        "{err}"
    );
    // Read as no value, a blank would count the lines without a length.
    for script in [
        r#"table.ref("lines").where("len", "").count()"#,
        r#"table.ref("lines").where("len", ["", "2h"]).count()"#,
    ] {
        let err = count(script).expect_err(script).to_string();
        assert!(
            err.contains("where(len): the value is empty"),
            "{script}: {err}"
        );
    }
}

#[tokio::test]
async fn surreal_relation_join_json_ordered() {
    let invoices = with_relation(
        seeded(true).await,
        RelationQuery::new("lines").with_order("net", SortDirection::Ascending),
        Aggregate::JoinJson("net".into()),
    );
    assert_eq!(
        read(&invoices, "r").await,
        json!({"invoice:one": [2, 6, 10], "invoice:two": [7], "invoice:three": []})
    );
}

#[tokio::test]
async fn surreal_relation_exists() {
    let invoices = with_relation(
        seeded(true).await,
        RelationQuery::new("lines").with_condition(surreal_expr!("void = {}", true)),
        Aggregate::Exists,
    );
    assert_eq!(
        read(&invoices, "r").await,
        json!({"invoice:one": true, "invoice:two": false, "invoice:three": false})
    );
    // An `OR` stays inside the correlation: invoice:three has no lines, so
    // line c's `net = 7` (invoice:two's) mustn't count for it. Plain links
    // correlate in the sub-select's WHERE, next to the `OR`.
    let either = Table::<SurrealDB, EmptyEntity>::new("invoice", seeded(false).await)
        .with_id_column("id")
        .with_many("lines", "invoice", line_table)
        .with_relation_column(
            "r",
            RelationQuery::new("lines").with_condition(surreal_expr!("void = true\nOR(net = 7)")),
            Aggregate::Exists,
        )
        .unwrap();
    assert_eq!(
        read(&either, "r").await,
        json!({"invoice:one": true, "invoice:two": true, "invoice:three": false})
    );
}

/// A limited aggregate takes its rows first, then skips missing values, as
/// SQL does: invoice:one's lowest-net line (d) has none, so its sum is 0.
#[tokio::test]
async fn surreal_relation_limit_before_skipping_missing_values() {
    let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", seeded(true).await)
        .with_id_column("id")
        .with_many("lines", "invoice", line_table)
        .with_relation_column(
            "r",
            RelationQuery::new("lines")
                .with_order("net", SortDirection::Ascending)
                .with_limit(1),
            Aggregate::Sum("net".into()),
        )
        .unwrap();
    assert_eq!(
        read(&invoices, "r").await,
        json!({"invoice:one": 0, "invoice:two": 7, "invoice:three": 0})
    );
}

#[tokio::test]
async fn surreal_relation_first() {
    let invoices = with_relation(
        seeded(true).await,
        RelationQuery::new("lines").with_order("net", SortDirection::Descending),
        Aggregate::First("net".into()),
    );
    assert_eq!(
        read(&invoices, "r").await,
        json!({"invoice:one": 10, "invoice:two": 7, "invoice:three": null})
    );
}

/// A has_one's field keeps the target's own conditions and the chain's
/// `where`, as on SQL: a hidden invoice gives null, not its value through
/// the link.
#[tokio::test]
async fn surreal_relation_field_keeps_target_conditions() {
    let db = seeded(true).await;
    for statement in [
        "UPDATE invoice:one SET number = 1, open = true",
        "UPDATE invoice:two SET number = 2, open = false",
    ] {
        db.execute(&surreal_expr!(statement)).await.unwrap();
    }
    fn open_invoices(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        Table::new("invoice", db)
            .with_id_column("id")
            .with_column_of::<i64>("number")
            .with_condition(surreal_expr!("open = {}", true))
    }
    let lines = |q: RelationQuery<vantage_surrealdb::Expr>| {
        line_table(db.clone())
            .with_one("invoice", "invoice", open_invoices)
            .with_relation_column("number", q, Aggregate::Field("number".into()))
            .unwrap()
    };
    assert_eq!(
        read(&lines(RelationQuery::new("invoice")), "number").await,
        json!({"line:a": 1, "line:b": 1, "line:c": null, "line:d": 1, "line:x": 1})
    );
    let not_one = RelationQuery::new("invoice").with_condition(surreal_expr!("number != {}", 1));
    assert_eq!(
        read(&lines(not_one), "number").await,
        json!({"line:a": null, "line:b": null, "line:c": null, "line:d": null, "line:x": null})
    );
}

/// A has_many target with a window has no clear set to aggregate: refused
/// when the column is read.
#[tokio::test]
async fn rollup_over_a_paginated_child_is_refused() {
    let db = seeded(true).await;
    fn first_line(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        let mut lines = line_table(db);
        lines.set_pagination(Some(Pagination::new(2, 1)));
        lines
    }
    let table = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_many("lines", "invoice", first_line)
        .with_rollup("lines", "lines", RollupOp::Count, None, None)
        .unwrap();
    assert_eq!(
        query_time_error(&table).await,
        "a roll-up's relation target can't have pagination"
    );
}

/// `node.with_many("children", "parent", node)`: `$parent` names the outer
/// row, so the subquery over the node's own table needs no alias. A column
/// aggregating itself is the named error, not an endless build.
#[tokio::test]
async fn a_self_referencing_rollup_counts_each_rows_children() {
    let db = seeded(true).await;
    for statement in [
        "DEFINE TABLE node SCHEMALESS",
        "CREATE node:root SET weight = 1",
        "CREATE node:a SET parent = node:root, weight = 2",
        "CREATE node:b SET parent = node:root, weight = 3",
        "CREATE node:c SET parent = node:a, weight = 4",
    ] {
        db.execute(&surreal_expr!(statement)).await.unwrap();
    }
    fn node(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        Table::new("node", db)
            .with_id_column("id")
            .with_column_of::<i64>("weight")
            .with_many("children", "parent", node)
    }
    let nodes = node(db.clone())
        .with_rollup("carried", "children", RollupOp::Sum, Some("weight"), None)
        .unwrap();
    let rows = nodes.list_values().await.unwrap();
    let carried: serde_json::Map<String, JsonValue> = rows
        .into_iter()
        .map(|(id, row)| (id.to_string(), JsonValue::from(row["carried"].clone())))
        .collect();
    assert_eq!(
        JsonValue::Object(carried),
        json!({"node:root": 5, "node:a": 4, "node:b": 0, "node:c": 0})
    );

    let itself = node(db)
        .with_rollup("weight", "children", RollupOp::Sum, Some("weight"), None)
        .unwrap();
    assert_eq!(
        query_time_error(&itself).await,
        "a roll-up column can't aggregate itself"
    );
}

/// Invoices and lines both keyed by a `doc`, not linked by the invoice id:
/// invoice:one (doc:a) has lines a (vat 5) and b (vat 7), invoice:two (doc:b)
/// line c (vat 3), invoice:three has no doc.
async fn seeded_by_doc(reference: bool) -> SurrealDB {
    let database = format!("rollup_{}", Uuid::new_v4().simple());
    let client = SurrealConnection::dsn(surreal_dsn(&database))
        .expect("Invalid SURREALDB_URL DSN")
        .connect()
        .await
        .expect("Failed to connect to SurrealDB");
    let db = SurrealDB::new(client);
    let reference = if reference { " REFERENCE" } else { "" };
    let schema = format!(
        "DEFINE TABLE doc SCHEMALESS; DEFINE TABLE invoice SCHEMALESS; \
         DEFINE TABLE line SCHEMALESS; \
         DEFINE FIELD doc ON line TYPE option<record<doc>>{reference}; \
         CREATE doc:a, doc:b; \
         CREATE invoice:one SET doc = doc:a; CREATE invoice:two SET doc = doc:b; \
         CREATE invoice:three; \
         CREATE line:a SET doc = doc:a, vat = 5; CREATE line:b SET doc = doc:a, vat = 7; \
         CREATE line:c SET doc = doc:b, vat = 3;"
    );
    for statement in schema.split("; ") {
        db.execute(&surreal_expr!(statement)).await.unwrap();
    }
    db.check_schema().await.unwrap();
    db
}

/// `invoice` built from a spec whose `lines` relation is joined by `keys`.
fn keyed_invoices(db: &SurrealDB, keys: &str) -> Table<SurrealDB, EmptyEntity> {
    let spec = |yaml: &str| -> SurrealVistaSpec { serde_yaml_ng::from_str(yaml).unwrap() };
    let line = spec(
        "name: line\n\
         columns:\n  id: { type: thing, flags: [id] }\n  doc: { type: string }\n  \
         vat: { type: int }\n",
    );
    let invoice = spec(&format!(
        "name: invoice\n\
         columns:\n  id: {{ type: thing, flags: [id] }}\n  doc: {{ type: string, references: doc }}\n\
         references:\n  lines: {{ table: line, kind: has_many, keys: {keys} }}\n"
    ));
    let resolver: Arc<dyn SpecResolver<SurrealVistaSpec>> =
        Arc::new(move |name: &str| (name == "line").then(|| line.clone()));
    db.vista_factory()
        .with_resolver(resolver)
        .table_from_spec(&invoice)
        .unwrap()
}

/// A `keys:` relation joins the child's key column to the parent's own key
/// column, not the relation name to the parent's id.
#[tokio::test]
async fn rollup_over_a_keyed_relation_joins_on_its_keys() {
    let keys = "[{ from: doc, to: doc }]";
    for reference in [true, false] {
        let db = seeded_by_doc(reference).await;
        let table = keyed_invoices(&db, keys)
            .with_rollup("vat", "lines", RollupOp::Sum, Some("vat"), None)
            .unwrap();
        // The roll-up is rendered, and the slow form warned about, when the
        // query is built.
        let (select, warnings) = warnings_during(|| table.try_select().unwrap().preview());
        let rows = table.list_values().await.unwrap();
        let mut sums: Vec<(String, JsonValue)> = rows
            .into_iter()
            .map(|(id, row)| {
                let vat = row
                    .get("vat")
                    .cloned()
                    .map_or(JsonValue::Null, JsonValue::from);
                (id.to_string(), vat)
            })
            .collect();
        sums.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            sums,
            [
                ("invoice:one".to_string(), json!(12)),
                ("invoice:three".to_string(), json!(0)),
                ("invoice:two".to_string(), json!(3)),
            ],
            "reference={reference}"
        );
        if reference {
            assert_eq!(warnings, "");
            assert!(
                select.contains("(doc<~line[WHERE vat != NONE AND vat != NULL].vat ?? [])"),
                "{select}"
            );
        } else {
            assert!(
                select.contains("FROM line WHERE doc = $parent.doc AND vat != NONE"),
                "{select}"
            );
            assert!(
                warnings.contains("roll-up over `line.doc`")
                    && warnings.contains("`DEFINE FIELD doc ON line TYPE record<doc> REFERENCE;`"),
                "{warnings}"
            );
        }
    }
}

/// A roll-up over a relation joined by more than one key is refused when a
/// query includes it: the lookup reads one key, and would aggregate rows the
/// other keys rule out.
#[tokio::test]
async fn rollup_over_a_multi_key_relation_is_refused() {
    let db = seeded_by_doc(true).await;
    let table = keyed_invoices(&db, "[{ from: doc, to: doc }, { from: id, to: invoice }]")
        .with_rollup("vat", "lines", RollupOp::Sum, Some("vat"), None)
        .unwrap();
    let error = query_time_error(&table).await;
    assert!(error.contains("more than one key"), "{error}");
    assert!(error.contains("`lines`"), "names the relation: {error}");
}

/// A relation expression that reads its rows from a sub-select (a has_one's
/// field over keys, an ordered list) narrows by every key. Line a is
/// invoice:one's and shares its doc; line b has no invoice; line c names
/// invoice:three, whose doc isn't c's, so the first key alone would match it.
#[tokio::test]
async fn relation_rows_over_several_keys_narrow_by_every_key() {
    use vantage_vista::JoinKey;

    let db = seeded_by_doc(true).await;
    for statement in [
        "UPDATE invoice:one SET name = 'One'",
        "UPDATE invoice:two SET name = 'Two'",
        "UPDATE invoice:three SET name = 'Three'",
        "UPDATE line:a SET invoice = invoice:one",
        "UPDATE line:c SET invoice = invoice:three",
    ] {
        db.execute(&surreal_expr!(statement)).await.unwrap();
    }
    let invoice = |db: SurrealDB| -> vantage_core::Result<Table<SurrealDB, EmptyEntity>> {
        Ok(Table::new("invoice", db)
            .with_id_column("id")
            .with_column_of::<String>("name"))
    };
    let lines = Table::<SurrealDB, EmptyEntity>::new("line", db.clone())
        .with_id_column("id")
        .with_column_of::<i64>("vat")
        .try_with_one_keyed(
            "owner",
            &[JoinKey::new("invoice", "id"), JoinKey::new("doc", "doc")],
            "invoice",
            invoice,
        )
        .unwrap()
        .with_relation_column(
            "owner_name",
            RelationQuery::new("owner"),
            Aggregate::Field("name".into()),
        )
        .unwrap();
    assert_eq!(
        read(&lines, "owner_name").await,
        json!({"line:a": "One", "line:b": null, "line:c": null})
    );

    let line = |db: SurrealDB| -> vantage_core::Result<Table<SurrealDB, EmptyEntity>> {
        Ok(Table::new("line", db)
            .with_id_column("id")
            .with_column_of::<i64>("vat"))
    };
    let invoices = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_id_column("id")
        .try_with_many_keyed(
            "lines",
            &[JoinKey::new("doc", "doc"), JoinKey::new("id", "invoice")],
            "line",
            line,
        )
        .unwrap()
        .with_relation_column(
            "vats",
            RelationQuery::new("lines").with_order("vat", SortDirection::Ascending),
            Aggregate::JoinJson("vat".into()),
        )
        .unwrap();
    assert_eq!(
        read(&invoices, "vats").await,
        json!({"invoice:one": [5], "invoice:two": [], "invoice:three": []})
    );
}

#[tokio::test]
async fn rollups_over_a_plain_link_use_parent_and_warn() {
    let db = seeded(false).await;
    for only_live in [false, true] {
        let (table, built) = warnings_during(|| invoices(db.clone(), only_live));
        assert_eq!(built, "", "adding a roll-up renders nothing");
        let (_, warnings) = warnings_during(|| table.try_select().unwrap());
        assert_eq!(
            rollups(&table).await,
            expected(only_live),
            "only_live={only_live}"
        );
        // Once per link: the first table's first query warns, no later one.
        assert_eq!(
            warnings.contains("`DEFINE FIELD invoice ON line TYPE record<invoice> REFERENCE;`"),
            !only_live,
            "{warnings}"
        );
    }

    let table = Table::<SurrealDB, EmptyEntity>::new("invoice", db)
        .with_many("lines", "invoice", line_table)
        .with_rollup("lines", "lines", RollupOp::Count, None, None)
        .unwrap();
    assert_eq!(
        table.select().preview(),
        "SELECT (count((SELECT VALUE id FROM line WHERE invoice = $parent.id))) AS lines \
         FROM invoice"
    );
}

/// `table.sum(c)` and the like: one value over the rows the list matches.
#[cfg(feature = "rhai")]
mod totals {
    use ciborium::Value as CborValue;
    use vantage_surrealdb::vista::rhai_source::eval_column_expr;
    use vantage_vista::{FilterOp, Page, SortDirection, Vista, VistaFactory};

    use super::*;

    /// A fresh `fuel_entry`: 2,000 rows of 10 litres for `van-1` (`e1`…),
    /// 3,000 of 1 for `van-2`, then `extra` statements, with `columns` added
    /// to the YAML.
    async fn fuel_with(extra: &str, columns: &str) -> vantage_core::Result<Vista> {
        let database = format!("totals_{}", Uuid::new_v4().simple());
        let connection = SurrealConnection::dsn(surreal_dsn(&database)).expect("a DSN");
        // Tests starting at once define the namespace together; the server
        // asks the losers of that write to retry.
        let mut attempts = 0;
        let client = loop {
            attempts += 1;
            match connection.clone().connect().await {
                Ok(client) => break client,
                Err(e) if attempts < 5 && e.to_string().contains("retried") => continue,
                Err(e) => panic!("Failed to connect to SurrealDB: {e}"),
            }
        };
        let db = SurrealDB::new(client);
        let rows: Vec<String> = (1..=5000)
            .map(|i| match i <= 2000 {
                true => format!("('e{i}', 'van-1', 10)"),
                false => format!("('e{i}', 'van-2', 1)"),
            })
            .collect();
        let insert = format!(
            "INSERT INTO fuel_entry (id, vehicle, litres) VALUES {}",
            rows.join(", ")
        );
        let setup = ["DEFINE TABLE fuel_entry SCHEMALESS", insert.as_str()];
        for statement in setup.into_iter().chain(extra.split("; ")) {
            if !statement.is_empty() {
                db.execute(&surreal_expr!(statement)).await.unwrap();
            }
        }
        db.vista_factory().from_yaml(&yaml(columns))
    }

    fn yaml(columns: &str) -> String {
        format!(
            "name: fuel_entry\ncolumns:\n  id: {{ type: thing, flags: [id] }}\n  \
             vehicle: {{ type: string, flags: [searchable] }}\n  litres: {{ type: float }}\n\
             {columns}surreal:\n  table: fuel_entry\n"
        )
    }

    async fn fuel(columns: &str) -> vantage_core::Result<Vista> {
        fuel_with("", columns).await
    }

    /// The load alone, over a mock: a load that fails reads no rows.
    fn load(columns: &str) -> vantage_core::Result<Vista> {
        let db = SurrealDB::new(surreal_client::SurrealMockBuilder::new().build());
        db.vista_factory().from_yaml(&yaml(columns))
    }

    const TOTAL: &str = "  total_litres: { type: float, expr: 'table.sum(\"litres\")' }\n";

    fn number(value: Option<&CborValue>) -> f64 {
        match value {
            Some(CborValue::Integer(i)) => i128::from(*i) as f64,
            Some(CborValue::Float(f)) => *f,
            Some(CborValue::Text(s)) => s.parse().unwrap(),
            Some(CborValue::Tag(_, inner)) => number(Some(inner)),
            other => panic!("not a number: {other:?}"),
        }
    }

    /// Every row of `page` carries `expected` in `column`.
    fn each_row(page: &Page, column: &str, expected: f64) {
        assert_eq!(page.rows.len(), 50);
        for (id, row) in &page.rows {
            assert_eq!(number(row.get(column)), expected, "{column} of {id}");
        }
    }

    fn van_1(vista: Vista) -> Vista {
        vista
            .with_condition("vehicle", FilterOp::Eq, CborValue::Text("van-1".into()))
            .unwrap()
    }

    #[tokio::test]
    async fn table_sum_follows_the_filter() {
        let vista = van_1(fuel(TOTAL).await.unwrap());
        let page = vista.fetch_window(0, 50).await.unwrap();
        each_row(&page, "total_litres", 20_000.0);
    }

    /// The page and the sort stay out of the total.
    #[tokio::test]
    async fn table_sum_is_the_same_on_a_far_page() {
        let vista = van_1(fuel(TOTAL).await.unwrap())
            .with_order("litres", SortDirection::Ascending)
            .unwrap();
        let page = vista.fetch_window(1500, 50).await.unwrap();
        each_row(&page, "total_litres", 20_000.0);
    }

    #[tokio::test]
    async fn table_sum_follows_the_search() {
        let vista = fuel(TOTAL).await.unwrap().with_search("van-2").unwrap();
        let page = vista.fetch_window(0, 50).await.unwrap();
        each_row(&page, "total_litres", 3_000.0);
    }

    #[tokio::test]
    async fn table_aggregates_read_each_op() {
        let vista = van_1(
            fuel(
                "  avg_l: { type: float, expr: 'table.avg(\"litres\")' }\n  \
                 min_l: { type: float, expr: 'table.min(\"litres\")' }\n  \
                 max_l: { type: float, expr: 'table.max(\"litres\")' }\n  \
                 entries: { type: int, expr: 'table.count()' }\n",
            )
            .await
            .unwrap(),
        );
        let page = vista.fetch_window(0, 50).await.unwrap();
        let ops = [
            ("avg_l", 10.0),
            ("min_l", 10.0),
            ("max_l", 10.0),
            ("entries", 2_000.0),
        ];
        for (column, expected) in ops {
            each_row(&page, column, expected);
        }
    }

    /// A decimal total keeps its fraction.
    #[tokio::test]
    async fn table_sum_of_an_expr_column() {
        let vista = fuel(
            "  double: { type: float, expr: 'surreal::expr(\"litres * 2\")' }\n  \
             total_double: { type: float, expr: 'table.sum(\"double\")' }\n  \
             part: { type: decimal, expr: 'surreal::expr(\"<decimal> litres / 64\")' }\n  \
             total_part: { type: decimal, expr: 'table.sum(\"part\")' }\n",
        )
        .await
        .unwrap();
        let page = vista.fetch_window(0, 50).await.unwrap();
        each_row(&page, "total_double", 46_000.0);
        each_row(&page, "total_part", 359.375);
    }

    #[test]
    fn table_sum_of_an_unknown_column_fails_the_load() {
        let Err(err) = load("  total: { type: float, expr: 'table.sum(\"litrs\")' }\n") else {
            panic!("the load fails");
        };
        let err = err.to_string();
        assert!(err.contains("`fuel_entry` has no column `litrs`"), "{err}");
    }

    #[test]
    fn table_sum_of_itself_fails_the_load() {
        let Err(err) =
            load("  total_litres: { type: float, expr: 'table.sum(\"total_litres\")' }\n")
        else {
            panic!("the load fails");
        };
        let err = err.to_string();
        assert!(err.contains("reads itself through its relations"), "{err}");
    }

    /// `math::sum` refuses a NONE: rows without `litres`, or with NULL, are
    /// left out of the total.
    #[tokio::test]
    async fn table_sum_skips_missing_values() {
        let vista = fuel_with(
            "CREATE fuel_entry:gap SET vehicle = 'van-1'; \
             CREATE fuel_entry:null SET vehicle = 'van-1', litres = NULL",
            TOTAL,
        )
        .await
        .unwrap();
        let page = vista.fetch_window(0, 50).await.unwrap();
        each_row(&page, "total_litres", 23_000.0);
    }

    /// Lines with `share`, each line's part of its invoice's net.
    fn shared_lines(db: SurrealDB) -> Table<SurrealDB, EmptyEntity> {
        line_table(db).with_expression("share", |t| {
            let code = r#"surreal::expr("<float> (net ?? 0)") / table.sum("net")"#;
            eval_column_expr(code, Some(t.clone()), vantage_rhai::Env::new()).unwrap()
        })
    }

    /// Invoices over [`shared_lines`] with `script` as column `name`.
    fn invoices_with(
        db: &SurrealDB,
        name: &str,
        script: &'static str,
    ) -> Table<SurrealDB, EmptyEntity> {
        Table::<SurrealDB, EmptyEntity>::new("invoice", db.clone())
            .with_id_column("id")
            .with_many("lines", "invoice", shared_lines)
            .with_expression(name, move |t| {
                eval_column_expr(script, Some(t.clone()), vantage_rhai::Env::new()).unwrap()
            })
    }

    /// A child's total read through a relation stays in the child's
    /// sub-select, where its rows are that parent's: each invoice's shares of
    /// its net add up to one. `share` is computed, so the roll-up reads it
    /// through a `$parent` sub-select over each link setup (the only
    /// `REFERENCE` link, one of two, a plain one). With a hand-written
    /// `$parent` condition on the relation, the child's total reads it as the
    /// invoice too.
    #[tokio::test]
    async fn a_related_tables_total_stays_in_its_row() {
        let scripts = [
            r#"table.ref("lines").sum("share")"#,
            r#"table.ref("lines").where(surreal::expr("invoice = $parent.id")).sum("share")"#,
        ];
        for (invoice, credit) in [(true, false), (true, true), (false, false)] {
            let db = seeded_with(invoice, credit).await;
            for code in scripts {
                let shares = read(&invoices_with(&db, "shares", code), "shares").await;
                for (id, expected) in [
                    ("invoice:one", 1.0),
                    ("invoice:two", 1.0),
                    ("invoice:three", 0.0),
                ] {
                    let share = shares[id].as_f64();
                    assert!(
                        share.is_some_and(|s| (s - expected).abs() < 1e-9),
                        "{id}, REFERENCE {invoice}/{credit}, {code}: {shares}"
                    );
                }
            }
        }
    }

    /// A relation narrowed on a child's computed column: the child's total
    /// inside the condition is over that invoice's lines. Line c is the only
    /// line of invoice two, so its share is 1; no other line's is. Counted
    /// over the only `REFERENCE` link (`<~line[WHERE …]`) and a plain one.
    #[tokio::test]
    async fn a_relation_condition_on_a_related_total_is_per_parent() {
        let script = r#"table.ref("lines").where("share", 1.0).count()"#;
        for (invoice, credit) in [(true, false), (false, false)] {
            let db = seeded_with(invoice, credit).await;
            let invoices = invoices_with(&db, "whole", script);
            assert_eq!(
                read(&invoices, "whole").await,
                json!({"invoice:one": 0, "invoice:two": 1, "invoice:three": 0}),
                "REFERENCE {invoice}/{credit}: {}",
                invoices.select().preview()
            );
        }
    }

    /// A record read by its id carries the table's total, not its own value.
    #[tokio::test]
    async fn a_record_by_id_carries_the_tables_total() {
        let vista = fuel(TOTAL).await.unwrap();
        let row = vista.get_value("e1").await.unwrap().expect("e1 exists");
        assert_eq!(number(row.get("total_litres")), 23_000.0);
    }
}
