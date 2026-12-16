//! Vista integration: typed `Table<MysqlDB, _>` → `Vista` and YAML → `Vista`.
//!
//! Requires a running MySQL on `mysql://vantage:vantage@localhost:3306/vantage`.
//! Each test uses a uniquely-suffixed table to avoid collisions. The cases
//! every SQL backend shares come from `vista_tests!` (`tests/common/vista.rs`).

#![cfg(feature = "vista")]

use std::error::Error;

use ciborium::Value as CborValue;
use vantage_dataset::prelude::*;
use vantage_sql::mysql::MysqlDB;
use vantage_sql::mysql::vista::MysqlVistaSpec;
use vantage_table::table::Table;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{Capability, ReferenceKind, VistaFactory};

type TestResult = std::result::Result<(), Box<dyn Error>>;

const MYSQL_URL: &str = "mysql://vantage:vantage@localhost:3306/vantage";

async fn setup(suffix: &str) -> (MysqlDB, String) {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let table_name = format!("vista_product_{}", suffix);

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS `{}`",
        table_name
    )))
    .execute(db.pool())
    .await
    .unwrap();

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{}` (
            id VARCHAR(255) PRIMARY KEY,
            name TEXT NOT NULL,
            price BIGINT NOT NULL,
            is_deleted BOOLEAN NOT NULL DEFAULT 0
        )",
        table_name
    )))
    .execute(db.pool())
    .await
    .unwrap();

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO `{}` VALUES \
         ('a', 'Alpha', 10, 0), \
         ('b', 'Beta', 20, 1), \
         ('c', 'Gamma', 30, 0)",
        table_name
    )))
    .execute(db.pool())
    .await
    .unwrap();

    (db, table_name)
}

fn product_table(db: MysqlDB, name: &str) -> Table<MysqlDB, EmptyEntity> {
    Table::<MysqlDB, EmptyEntity>::new(name, db)
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<i64>("price")
        .with_column_of::<bool>("is_deleted")
}

async fn product(suffix: &str) -> (MysqlDB, Table<MysqlDB, EmptyEntity>) {
    let (db, name) = setup(suffix).await;
    (db.clone(), product_table(db, &name))
}

async fn typed_events(suffix: &str) -> (MysqlDB, String) {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let name = format!("vista_events_{suffix}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS `{name}`"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{name}` (
            id VARCHAR(64) PRIMARY KEY,
            due DATE NULL,
            at DATETIME(6) NULL,
            amount DECIMAL(10, 2) NULL,
            qty BIGINT NULL,
            starts TIME NULL,
            size BIGINT NULL,
            meta TEXT NULL,
            doc JSON NULL
        )"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    (db, name)
}

async fn binary_files(suffix: &str) -> (MysqlDB, String) {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let name = format!("vista_files_{suffix}");
    for sql in [
        format!("DROP TABLE IF EXISTS `{name}`"),
        format!(
            "CREATE TABLE `{name}` (id VARCHAR(64) PRIMARY KEY, name TEXT NULL, \
             content LONGBLOB NULL)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }
    (db, name)
}

async fn reserved_words(suffix: &str) -> (MysqlDB, String) {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let name = format!("vista_flags_{suffix}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS `{name}`"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{name}` (id VARCHAR(64) PRIMARY KEY, `default` BOOLEAN)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO `{name}` VALUES ('on', true), ('off', false)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    (db, name)
}

vista_tests!(MysqlVistaSpec, "mysql");

/// `HH:MM` is a time of day, and minute-precision naive text a timestamp
/// (UTC assumed), as on SQLite.
#[tokio::test]
async fn vista_time_and_timestamp_take_minute_precision() -> TestResult {
    let (db, name) = typed_events("minutes").await;
    let vista = db.vista_factory().from_yaml(&format!(
        "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
         at: {{ type: timestamp }}\n  starts: {{ type: time }}\nmysql:\n  table: {name}\n"
    ))?;
    let tagged = |tag: u64, s: &str| CborValue::Tag(tag, Box::new(CborValue::Text(s.into())));
    for (id, at) in [("t", "2026-12-10T09:30"), ("space", "2026-12-10 09:30")] {
        let row: Record<CborValue> = [("at", at), ("starts", "09:30")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), CborValue::Text(v.into())))
            .collect();
        vista.insert_value(id, &row).await?;
        let stored = vista.get_value(id).await?.expect("inserted");
        assert_eq!(stored["starts"], tagged(101, "09:30:00.000000"), "{id}");
        assert_eq!(
            stored["at"],
            tagged(0, "2026-12-10T09:30:00.000000Z"),
            "{id}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn vista_lists_typed_mysql_as_cbor() -> TestResult {
    let (db, name) = setup("list").await;
    let table = product_table(db.clone(), &name);
    let vista = db.vista_factory().from_table(table)?;

    assert_eq!(vista.name(), name);
    assert_eq!(vista.id_column(), Some("id"));

    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 3);

    let alpha = rows.get("a").expect("row a");
    assert_eq!(
        alpha.get("name"),
        Some(&CborValue::Text("Alpha".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn vista_capabilities_advertise_read_write() -> TestResult {
    let (db, name) = setup("caps").await;
    let table = product_table(db.clone(), &name);
    let vista = db.vista_factory().from_table(table)?;

    let caps = vista.capabilities();
    assert!(caps.has(Capability::Insert));
    assert!(caps.has(Capability::Update));
    assert!(caps.has(Capability::Delete));
    assert!(caps.has(Capability::ConfineWrites));
    assert!(caps.has(Capability::Import));
    assert!(caps.has(Capability::Order));
    assert!(caps.has(Capability::Search));
    assert!(caps.has(Capability::FilterOps));
    assert!(caps.has(Capability::NativeConditions));
    assert!(caps.has(Capability::Window));
    assert!(caps.has(Capability::Traverse));
    assert!(caps.has(Capability::WritesReachHooks));
    assert!(caps.has(Capability::Binary));
    assert!(!caps.has(Capability::Subscribe));
    assert!(!caps.has(Capability::Cursor));
    Ok(())
}

fn field(name: &str, value: CborValue) -> Record<CborValue> {
    let mut r = Record::new();
    r.insert(name.to_string(), value);
    r
}

/// A `cart` whose `items` column is a JSON array (TEXT), surfaced as a
/// contains-many relation — same JSON-blob round-trip as SQLite.
fn cart_table(db: MysqlDB, table: &str) -> Table<MysqlDB, EmptyEntity> {
    Table::<MysqlDB, EmptyEntity>::new(table, db)
        .with_id_column("id")
        .with_column_of::<String>("items")
        .with_contained_many(
            "items",
            "items",
            |db| {
                Table::new("items", db)
                    .with_column_of::<String>("sku")
                    .with_column_of::<i64>("qty")
            },
            None,
        )
}

#[tokio::test]
async fn contained_json_column_round_trips_on_mysql() -> TestResult {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let t = "vista_cart_contained";
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS `{t}`")))
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{t}` (id VARCHAR(255) PRIMARY KEY, items TEXT NOT NULL)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO `{t}` VALUES ('c1', '[{{"sku":"a","qty":1}},{{"sku":"b","qty":2}}]')"#
    )))
    .execute(db.pool())
    .await
    .unwrap();

    let vista = db.vista_factory().from_table(cart_table(db.clone(), t))?;
    assert_eq!(
        vista.references()["items"].kind,
        ReferenceKind::ContainsMany
    );

    let cart = vista.get_value("c1").await?.unwrap();
    assert!(matches!(cart.get("items"), Some(CborValue::Text(_))));
    let items = vista.get_ref("items", Some(&cart))?;
    assert_eq!(items.list_values().await?.len(), 2);

    let mut line = Record::new();
    line.insert("sku".to_string(), CborValue::Text("c".into()));
    line.insert("qty".to_string(), CborValue::Integer(3i64.into()));
    let new_id = items.insert_return_id_value(&line).await?;
    assert_eq!(new_id, "2");

    let cart2 = vista.get_value("c1").await?.unwrap();
    let items2 = vista.get_ref("items", Some(&cart2))?;
    assert_eq!(items2.list_values().await?.len(), 3);

    items2
        .patch_value("0", &field("qty", CborValue::Integer(99i64.into())))
        .await?;
    let cart3 = vista.get_value("c1").await?.unwrap();
    let items3 = vista.get_ref("items", Some(&cart3))?;
    assert_eq!(
        items3.get_value("0").await?.unwrap().get("qty"),
        Some(&CborValue::Integer(99i64.into()))
    );

    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE `{t}`")))
        .execute(db.pool())
        .await
        .ok();
    Ok(())
}

/// Without the `rhai` feature a `modify:` script cannot run, so the build
/// fails instead of silently skipping it.
#[cfg(not(feature = "rhai"))]
#[tokio::test]
async fn vista_yaml_modify_without_rhai_errors() -> TestResult {
    let db = MysqlDB::connect(MYSQL_URL).await?;
    let yaml = r#"
name: product
columns:
  id: { type: string, flags: [id] }
mysql:
  table: product
  modify: |
    self.with_condition(sql::ident("price") > 15)
"#;
    let err = db
        .vista_factory()
        .from_yaml(yaml)
        .map(drop)
        .expect_err("modify needs the rhai feature");
    let msg = err.to_string();
    assert!(
        msg.contains("modify") && msg.contains("`rhai` feature"),
        "{msg}"
    );
    Ok(())
}

/// A number out of a CBOR cell: `SUM(int)` is `DECIMAL`, read as text.
#[cfg(feature = "rhai")]
fn number(value: Option<&CborValue>) -> f64 {
    match value {
        Some(CborValue::Integer(i)) => i128::from(*i) as f64,
        Some(CborValue::Float(f)) => *f,
        Some(CborValue::Text(s)) => s.parse().unwrap(),
        Some(CborValue::Tag(_, inner)) => number(Some(inner)),
        other => panic!("not a number: {other:?}"),
    }
}

/// `table.sum(c)` totals the rows the filter leaves, not the page: over an
/// int, a float and a decimal column, keeping the fraction. `SUM(int)` is
/// `DECIMAL`; an `int` total still reads as an integer.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn table_sum_follows_the_filter() -> TestResult {
    let db = MysqlDB::connect(MYSQL_URL).await?;
    let t = "vista_fuel_sum";
    let rows: Vec<String> = (1..=10)
        .map(|i| match i {
            1..=3 => format!("('e{i}', 'van-1', 10, 2.125, 102918.86)"),
            4 => format!("('e{i}', 'van-1', 10, 2.125, 102918.87)"),
            _ => format!("('e{i}', 'van-2', 1, 0.5, 0.5)"),
        })
        .collect();
    for sql in [
        format!("DROP TABLE IF EXISTS `{t}`"),
        format!(
            "CREATE TABLE `{t}` (id VARCHAR(20) PRIMARY KEY, vehicle VARCHAR(20), litres INT, \
             cost DOUBLE, price DECIMAL(10, 2))"
        ),
        format!("INSERT INTO `{t}` VALUES {}", rows.join(", ")),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await?;
    }
    let vista = db
        .vista_factory()
        .from_yaml(&format!(
            "name: {t}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
             vehicle: {{ type: string }}\n  litres: {{ type: int }}\n  cost: {{ type: float }}\n  \
             price: {{ type: decimal }}\n  \
             total_litres: {{ type: int, expr: 'table.sum(\"litres\")' }}\n  \
             total_cost: {{ type: float, expr: 'table.sum(\"cost\")' }}\n  \
             total_price: {{ type: decimal, expr: 'table.sum(\"price\")' }}\n  \
             avg_price: {{ type: decimal, expr: 'table.avg(\"price\")' }}\n\
             mysql:\n  table: {t}\n"
        ))?
        .with_condition(
            "vehicle",
            vantage_vista::FilterOp::Eq,
            CborValue::Text("van-1".into()),
        )?;
    let page = vista.fetch_window(0, 2).await?;
    assert_eq!(page.rows.len(), 2);
    for (id, row) in &page.rows {
        assert_eq!(
            row.get("total_litres"),
            Some(&CborValue::Integer(40.into())),
            "{id}"
        );
        assert_eq!(number(row.get("total_cost")), 8.5, "{id}");
        assert_eq!(number(row.get("total_price")), 411_675.45, "{id}");
        assert_eq!(number(row.get("avg_price")), 102_918.862_5, "{id}");
    }
    Ok(())
}

/// Create suffixed `client` and `orders` tables and return their names.
async fn clients_orders(suffix: &str) -> (MysqlDB, String, String) {
    let db = MysqlDB::connect(MYSQL_URL).await.unwrap();
    let client_t = format!("vista_client_{suffix}");
    let orders_t = format!("vista_orders_{suffix}");

    for t in [&client_t, &orders_t] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS `{t}`")))
            .execute(db.pool())
            .await
            .unwrap();
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{client_t}` (id VARCHAR(255) PRIMARY KEY, name TEXT NOT NULL)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE `{orders_t}` (id VARCHAR(255) PRIMARY KEY, client_id VARCHAR(255) NOT NULL, total BIGINT NOT NULL)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO `{client_t}` VALUES ('alice','Alice'),('bob','Bob')"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO `{orders_t}` VALUES ('o1','alice',10),('o2','alice',20),('o3','bob',30)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    (db, client_t, orders_t)
}
