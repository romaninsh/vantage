//! The write contract on PostgreSQL: confined, idempotent, invariant-filling.

use vantage_sql::postgres::operation::PostgresOperation;
use vantage_sql::postgres::{AnyPostgresType, PostgresDB};
use vantage_table::table::Table;
use vantage_types::EmptyEntity;

const PG_URL: &str = "postgres://vantage:vantage@localhost:5433/vantage";

/// A fresh `item_<test>` table, so tests running in parallel don't share rows.
async fn item(test: &str) -> Table<PostgresDB, EmptyEntity> {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = format!("item_{test}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS \"{name}\""
    )))
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, name TEXT, parent TEXT, price BIGINT, email TEXT UNIQUE)"
    )))
    .execute(db.pool())
    .await
    .unwrap();
    Table::new(&name, db)
        .with_id_column("id")
        .with_text_id()
        .with_column_of::<String>("name")
        .with_column_of::<String>("parent")
        .with_column_of::<i64>("price")
        .with_column_of::<String>("email")
}

safe_writes_tests!(PostgresDB, AnyPostgresType);

/// `table` narrowed by the rule `script`, as an app's rule file does.
fn rule(table: Table<PostgresDB, EmptyEntity>, script: &str) -> Table<PostgresDB, EmptyEntity> {
    use ciborium::Value as CborValue;
    use vantage_rhai::{Env, Host, Limits};
    use vantage_table::rule::{RuleCodec, TableRuleTarget};
    use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

    let host = Host::builder(Limits::background())
        .vocab_fn(register_rule_vocab)
        .vocab_fn(vantage_sql::postgres::vista::register_rule_conditions)
        .build();
    let codec = RuleCodec::<PostgresDB> {
        to_cbor: |v| v.value().clone(),
        from_cbor: AnyPostgresType::untyped,
        id_cbor: |id| CborValue::Text(id.clone()),
    };
    let target = TableRuleTarget::new(table, codec);
    let handle = RuleHandle::new(Box::new(target.clone()));
    eval_rule_script(&host, script, Env::new(), &handle).unwrap();
    target.into_table()
}

/// An insert binds its timestamp as one, and the patch's check binds the
/// stored row's, read back as text. Both must reach PostgreSQL as a timestamp:
/// the connection keeps the statement's first types, and the rule compares.
#[tokio::test]
async fn a_rule_on_a_timestamp_holds_for_an_insert_then_a_patch() {
    use chrono::{DateTime, Utc};
    use vantage_dataset::prelude::*;

    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = "item_timestamp_rule";
    for sql in [
        format!("DROP TABLE IF EXISTS \"{name}\""),
        format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, name TEXT, taken_at TIMESTAMPTZ)"),
        format!("INSERT INTO \"{name}\" VALUES ('a', 'old', now())"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }
    let mut table = Table::<PostgresDB, EmptyEntity>::new(name, db)
        .with_id_column("id")
        .with_text_id()
        .with_column_of::<String>("name")
        .with_column_of::<DateTime<Utc>>("taken_at");
    table.add_condition(vantage_sql::postgres_expr!(
        "taken_at > now() - interval '1 day'"
    ));

    let mut row = vantage_types::Record::new();
    row.insert("taken_at".to_string(), AnyPostgresType::new(Utc::now()));
    table.insert_value("b".to_string(), &row).await.unwrap();

    let mut patch = vantage_types::Record::new();
    patch.insert("name".to_string(), AnyPostgresType::new("new".to_string()));
    table.patch_value("a".to_string(), &patch).await.unwrap();
}

#[tokio::test]
async fn patch_through_is_not_true_rule_on_postgres() {
    use vantage_dataset::prelude::*;

    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = "item_is_not_true_rule";
    for sql in [
        format!("DROP TABLE IF EXISTS \"{name}\""),
        format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, name TEXT, is_template BOOLEAN)"),
        format!("INSERT INTO \"{name}\" VALUES ('a', 'old', false), ('b', 'old', NULL)"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }

    let table = Table::<PostgresDB, EmptyEntity>::new(name, db)
        .with_id_column("id")
        .with_text_id()
        .with_column_of::<String>("name")
        .with_column_of::<bool>("is_template");
    let table = rule(table, r#"table.where("is_template", "is_not", true);"#);

    let mut patch = vantage_types::Record::new();
    patch.insert("name".to_string(), AnyPostgresType::new("new".to_string()));
    table.patch_value("a".to_string(), &patch).await.unwrap();

    let mut patch = vantage_types::Record::new();
    patch.insert(
        "is_template".to_string(),
        AnyPostgresType::untyped(ciborium::Value::Bool(false)),
    );
    table.patch_value("a".to_string(), &patch).await.unwrap();

    // A NULL in the stored row reads back untyped.
    let mut patch = vantage_types::Record::new();
    patch.insert("name".to_string(), AnyPostgresType::new("new".to_string()));
    table.patch_value("b".to_string(), &patch).await.unwrap();

    let mut out = vantage_types::Record::new();
    out.insert("is_template".to_string(), AnyPostgresType::new(true));
    let err = table.patch_value("a".to_string(), &out).await.unwrap_err();
    assert!(format!("{err:?}").contains("set"), "{err:?}");

    // An untyped NULL, as a vista record carries it.
    let mut patch = vantage_types::Record::new();
    patch.insert(
        "is_template".to_string(),
        AnyPostgresType::untyped(ciborium::Value::Null),
    );
    table.patch_value("a".to_string(), &patch).await.unwrap();

    // A column the record leaves out reads as NULL.
    let mut row = vantage_types::Record::new();
    row.insert("name".to_string(), AnyPostgresType::new("c".to_string()));
    table.insert_value("c".to_string(), &row).await.unwrap();
}
