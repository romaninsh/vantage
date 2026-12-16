//! The `expr:` vocabulary: `sql::json`, and `table.ref(…)` relation
//! expressions building the same SQL as the Rust API.

use ciborium::Value as CborValue;
use vantage_dataset::traits::ReadableValueSet;
use vantage_rhai::rhai::Dynamic;
use vantage_rhai::{Env, Host, Limits};
use vantage_sql::sqlite::SqliteDB;
use vantage_sql::sqlite::vista::rhai_source::{eval_column_expr, register_sqlite_onto};
use vantage_table::sorting::SortDirection;
use vantage_table::table::{Aggregate, RelationQuery, Table};
use vantage_types::EmptyEntity;
use vantage_vista::rhai::{DataVocab, Terminals};
use vantage_vista::{FilterOp, Page, Vista, VistaFactory};

fn project(db: SqliteDB) -> Table<SqliteDB, EmptyEntity> {
    Table::new("rx_project", db)
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_many("tags", "a", project_tag)
}

fn project_tag(db: SqliteDB) -> Table<SqliteDB, EmptyEntity> {
    Table::new("rx_project_tag", db)
        .with_id_column("id")
        .with_column_of::<i64>("a")
        .with_column_of::<i64>("b")
        .with_column_of::<String>("tag_name")
}

async fn db() -> SqliteDB {
    SqliteDB::connect("sqlite::memory:").await.unwrap()
}

/// `p.n` sums `t.m`, and `t.m` reads `p.n` back: a cycle, refused with a
/// named error instead of building until the stack runs out.
#[tokio::test]
async fn relation_columns_reading_each_other_are_a_named_error() {
    fn p(db: SqliteDB) -> Table<SqliteDB, EmptyEntity> {
        Table::new("rx_p", db)
            .with_id_column("id")
            .with_many("ts", "p_id", t)
            .with_relation_column("n", RelationQuery::new("ts"), Aggregate::Sum("m".into()))
            .unwrap()
    }
    fn t(db: SqliteDB) -> Table<SqliteDB, EmptyEntity> {
        Table::new("rx_t", db)
            .with_id_column("id")
            .with_column_of::<String>("p_id")
            .with_one("p", "p_id", p)
            .with_relation_column("m", RelationQuery::new("p"), Aggregate::Field("n".into()))
            .unwrap()
    }
    let err = p(db().await).check_expressions().unwrap_err().to_string();
    assert!(err.contains("reads itself through its relations"), "{err}");
    assert!(err.contains("rx_p"), "names the table: {err}");
}

#[test]
fn rhai_sql_json_renders_per_dialect() {
    let text = r#"sql::json(sql::ident("name"), "en_US")"#;
    let sqlite = |code| eval_column_expr(code, None, Env::new()).unwrap().preview();
    assert_eq!(sqlite(text), "JSON_EXTRACT(\"name\", '$.en_US')");
    let serbian = r#"sql::json(sql::ident("name"), "sr@latin")"#;
    assert_eq!(sqlite(serbian), "JSON_EXTRACT(\"name\", '$.\"sr@latin\"')");
    #[cfg(feature = "postgres")]
    {
        let raw = r#"sql::json_raw(sql::ident("name"), "en_US")"#;
        let postgres = |code| {
            vantage_sql::postgres::vista::rhai_source::eval_column_expr(code, None, Env::new())
                .unwrap()
                .preview()
        };
        assert_eq!(postgres(text), "\"name\" ->> 'en_US'");
        assert_eq!(postgres(raw), "\"name\" -> 'en_US'");
        let path = r#"sql::json(sql::ident("meta"), ["specs", "volts"])"#;
        assert_eq!(postgres(path), "\"meta\" -> 'specs' ->> 'volts'");
        assert_eq!(postgres(serbian), "\"name\" ->> 'sr@latin'");
    }
    #[cfg(feature = "mysql")]
    {
        let mysql = |code| {
            vantage_sql::mysql::vista::rhai_source::eval_column_expr(code, None, Env::new())
                .unwrap()
                .preview()
        };
        assert_eq!(mysql(text), "JSON_UNQUOTE(JSON_EXTRACT(`name`, '$.en_US'))");
        // MySQL reads `en-US` or `1st` bare as a broken path; they're quoted.
        let dashed = r#"sql::json(sql::ident("name"), ["en-US", "1st"])"#;
        assert_eq!(
            mysql(dashed),
            "JSON_UNQUOTE(JSON_EXTRACT(`name`, '$.\"en-US\".\"1st\"'))"
        );
        assert_eq!(
            mysql(serbian),
            "JSON_UNQUOTE(JSON_EXTRACT(`name`, '$.\"sr@latin\"'))"
        );
    }
    // A key is written into the SQL, so anything but a plain name is refused.
    for key in ["a' OR 1=1 --", "a'b", "a.b", "a\\\\b", "{a}", ""] {
        let quoted = format!(r#"sql::json(sql::ident("meta"), "{key}")"#);
        let err = eval_column_expr(&quoted, None, Env::new())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("path keys are letters, digits, `_`, `-` and `@`"),
            "{key}: {err}"
        );
    }
}

#[tokio::test]
async fn rhai_relation_chain_builds_expression() {
    let table = project(db().await);
    let script = r#"table.ref("tags").order_by("tag_name").join_json("b")"#;
    let from_script = eval_column_expr(script, Some(table.clone()), Env::new()).unwrap();
    let from_rust = table
        .relation_expression(
            &RelationQuery::new("tags").with_order("tag_name", SortDirection::Ascending),
            &Aggregate::JoinJson("b".into()),
        )
        .unwrap();
    assert_eq!(from_script.preview(), from_rust.preview());

    let counted = eval_column_expr(
        r#"table.ref("tags").where("b", 5).exists()"#,
        Some(table),
        Env::new(),
    )
    .unwrap()
    .preview();
    assert!(
        counted.starts_with("EXISTS (SELECT 1 FROM \"rx_project_tag\""),
        "{counted}"
    );
    assert!(counted.ends_with("AND b = 5)"), "{counted}");
}

#[tokio::test]
async fn rhai_relation_unknown_relation_errors() {
    let err = eval_column_expr(
        r#"table.ref("tagz").count()"#,
        Some(project(db().await)),
        Env::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("tagz"), "names the relation: {err}");
    assert!(err.contains("rx_project"), "names the table: {err}");
}

/// A `where` column the child doesn't have is an error naming it, not a
/// reference SQL would resolve to the outer table's column of that name. An
/// empty value (an unset `session.uid`) is refused rather than widening.
#[tokio::test]
async fn rhai_relation_unknown_where_column_errors() {
    let err = eval_column_expr(
        r#"table.ref("tags").where("name", "x").count()"#,
        Some(project(db().await)),
        Env::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("no column `name`"), "{err}");
    assert!(
        err.contains("rx_project_tag"),
        "names the child table: {err}"
    );
    let empty = eval_column_expr(
        r#"table.ref("tags").where("b", ()).count()"#,
        Some(project(db().await)),
        Env::new(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        empty.contains("where(b): the value is empty (()); use null() to match NULL"),
        "{empty}"
    );
}

/// A hook-style script narrowing a data handle by a query expression, as a
/// line copied from an `expr:` would: refused, naming the verb.
#[test]
fn rhai_vocab_refuses_expression_as_value() {
    let host = Host::builder(Limits::background())
        .vocab_fn(register_sqlite_onto)
        .vocab(DataVocab::new(Terminals::Describe))
        .build();
    let env = Env::new().var(
        "self",
        Dynamic::from(vantage_vista::rhai::Handle::named("rx_project")),
    );
    let script = host
        .compile(&vantage_rhai::Block::from(
            r#"self.where("name", sql::json(sql::ident("name"), "en_US"))"#,
        ))
        .unwrap();
    let err = script.eval(&env).unwrap_err().to_string();
    assert!(err.contains("`where` takes a value"), "{err}");
    assert!(err.contains("query expression"), "{err}");
}

/// `fuel_entry`: 2,000 rows of 10 litres for `van-1`, 3,000 of 1 for
/// `van-2`, with `columns` added to the YAML.
async fn fuel(columns: &str) -> vantage_core::Result<Vista> {
    let db = db().await;
    sqlx::query("CREATE TABLE fuel_entry (id TEXT PRIMARY KEY, vehicle TEXT, litres REAL)")
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000) \
         INSERT INTO fuel_entry SELECT 'e' || i, \
         CASE WHEN i <= 2000 THEN 'van-1' ELSE 'van-2' END, \
         CASE WHEN i <= 2000 THEN 10 ELSE 1 END FROM n",
    )
    .execute(db.pool())
    .await
    .unwrap();
    db.vista_factory().from_yaml(&format!(
        "name: fuel_entry\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
         vehicle: {{ type: string, flags: [searchable] }}\n  litres: {{ type: float }}\n\
         {columns}sqlite:\n  table: fuel_entry\n"
    ))
}

const TOTAL: &str = "  total_litres: { type: float, expr: 'table.sum(\"litres\")' }\n";

fn number(value: Option<&CborValue>) -> f64 {
    match value {
        Some(CborValue::Integer(i)) => i128::from(*i) as f64,
        Some(CborValue::Float(f)) => *f,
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
async fn table_sum_covers_every_row() {
    let vista = fuel(TOTAL).await.unwrap();
    each_row(
        &vista.fetch_window(0, 50).await.unwrap(),
        "total_litres",
        23_000.0,
    );
}

#[tokio::test]
async fn table_sum_follows_the_filter() {
    let vista = van_1(fuel(TOTAL).await.unwrap());
    each_row(
        &vista.fetch_window(0, 50).await.unwrap(),
        "total_litres",
        20_000.0,
    );
}

/// The page and the sort stay out of the total.
#[tokio::test]
async fn table_sum_is_the_same_on_a_far_page() {
    let vista = van_1(fuel(TOTAL).await.unwrap())
        .with_order("litres", vantage_vista::SortDirection::Ascending)
        .unwrap();
    let page = vista.fetch_window(1500, 50).await.unwrap();
    each_row(&page, "total_litres", 20_000.0);
}

#[tokio::test]
async fn table_sum_follows_the_search() {
    let vista = fuel(TOTAL).await.unwrap().with_search("van-2").unwrap();
    each_row(
        &vista.fetch_window(0, 50).await.unwrap(),
        "total_litres",
        3_000.0,
    );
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
    for (column, expected) in [
        ("avg_l", 10.0),
        ("min_l", 10.0),
        ("max_l", 10.0),
        ("entries", 2_000.0),
    ] {
        each_row(&page, column, expected);
    }
}

/// A fractional total keeps its fraction.
#[tokio::test]
async fn table_sum_of_an_expr_column() {
    let vista = fuel(
        "  double: { type: float, expr: 'sql::expr(\"litres * 2\")' }\n  \
         total_double: { type: float, expr: 'table.sum(\"double\")' }\n  \
         part: { type: float, expr: 'sql::expr(\"litres / 64.0\")' }\n  \
         total_part: { type: float, expr: 'table.sum(\"part\")' }\n",
    )
    .await
    .unwrap();
    let page = vista.fetch_window(0, 50).await.unwrap();
    each_row(&page, "total_double", 46_000.0);
    each_row(&page, "total_part", 359.375);
}

#[tokio::test]
async fn table_sum_of_an_unknown_column_fails_the_load() {
    let err = fuel("  total: { type: float, expr: 'table.sum(\"litrs\")' }\n")
        .await
        .expect_err("the load fails")
        .to_string();
    assert!(err.contains("`fuel_entry` has no column `litrs`"), "{err}");
}

/// Invoices `one` (lines a 10, b 6, x 2, d without a net), `two` (line c
/// 7) and `three` (none); the lines carry `share`, each line's part of its
/// invoice's net, and the invoices `script` as column `name`.
async fn invoices_with(name: &str, script: &'static str) -> Table<SqliteDB, EmptyEntity> {
    let db = db().await;
    for statement in [
        "CREATE TABLE invoice (id TEXT PRIMARY KEY)",
        "CREATE TABLE line (id TEXT PRIMARY KEY, invoice_id TEXT, net REAL)",
        "INSERT INTO invoice VALUES ('one'), ('two'), ('three')",
        "INSERT INTO line VALUES ('a', 'one', 10), ('b', 'one', 6), ('x', 'one', 2), \
         ('d', 'one', NULL), ('c', 'two', 7)",
    ] {
        sqlx::query(statement).execute(db.pool()).await.unwrap();
    }
    fn lines(db: SqliteDB) -> Table<SqliteDB, EmptyEntity> {
        Table::new("line", db)
            .with_id_column("id")
            .with_column_of::<String>("invoice_id")
            .with_column_of::<f64>("net")
            .with_expression("share", |t| {
                let code = r#"sql::expr("net / {}", [table.sum("net")])"#;
                eval_column_expr(code, Some(t.clone()), Env::new()).unwrap()
            })
    }
    Table::new("invoice", db)
        .with_id_column("id")
        .with_many("lines", "invoice_id", lines)
        .with_expression(name, move |t| {
            eval_column_expr(script, Some(t.clone()), Env::new()).unwrap()
        })
}

/// Column `name` of invoices one, two and three, rounded to 9 places.
async fn per_invoice(invoices: &Table<SqliteDB, EmptyEntity>, name: &str) -> [Option<f64>; 3] {
    let rows = invoices.list_values().await.unwrap();
    ["one", "two", "three"].map(|id| {
        serde_json::Value::from(rows[id][name].clone())
            .as_f64()
            .map(|v| (v * 1e9).round() / 1e9)
    })
}

/// A child's total read through a relation is over that parent's rows:
/// each invoice's shares add up to one.
#[tokio::test]
async fn a_related_tables_total_stays_in_its_row() {
    let invoices = invoices_with("shares", r#"table.ref("lines").sum("share")"#).await;
    assert_eq!(
        per_invoice(&invoices, "shares").await,
        [Some(1.0), Some(1.0), Some(0.0)],
        "{}",
        invoices.select().preview()
    );
}

/// A relation narrowed on a child's computed column: the child's total
/// inside the condition is over that invoice's lines. Line c is the only
/// line of invoice two, so its share is 1; no other line's is.
#[tokio::test]
async fn a_relation_condition_on_a_related_total_is_per_parent() {
    let invoices =
        invoices_with("whole", r#"table.ref("lines").where("share", 1.0).count()"#).await;
    assert_eq!(
        per_invoice(&invoices, "whole").await,
        [Some(0.0), Some(1.0), Some(0.0)],
        "{}",
        invoices.select().preview()
    );
}

#[tokio::test]
async fn table_sum_of_itself_fails_the_load() {
    let err = fuel("  total_litres: { type: float, expr: 'table.sum(\"total_litres\")' }\n")
        .await
        .expect_err("the load fails")
        .to_string();
    assert!(err.contains("reads itself through its relations"), "{err}");
}
