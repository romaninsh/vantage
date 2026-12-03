//! Expression ids, relation expressions and `sql::concat` on SQLite: see
//! `common/expression_ids.rs`, `common/relation_aggregates.rs` and
//! `common/rhai_concat.rs`.

use vantage_expressions::Expression;
#[allow(unused_imports)]
use vantage_sql::sqlite::operation::SqliteOperation;
use vantage_sql::sqlite::{AnySqliteType, SqliteDB, sqlite_ident};
use vantage_sql::sqlite_expr;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;

async fn connect() -> SqliteDB {
    SqliteDB::connect("sqlite::memory:").await.unwrap()
}

fn quote(name: &str) -> String {
    format!("\"{name}\"")
}

const TEXT: &str = "TEXT";

const AUTO_ID: &str = "INTEGER PRIMARY KEY";

fn insert_ignore(table: &str, values: &str) -> String {
    format!("INSERT OR IGNORE INTO {table} VALUES {values}")
}

fn link_id() -> Expression<AnySqliteType> {
    sqlite_expr!("{} || ':' || {}", (sqlite_ident("a")), (sqlite_ident("b")))
}

expression_ids_tests!(SqliteDB, AnySqliteType);
relation_aggregates_tests!(SqliteDB, AnySqliteType);
relation_rules_or_tests!(
    SqliteDB,
    AnySqliteType,
    vantage_sql::sqlite::vista::register_rule_conditions
);
relation_rule_inserts_tests!(
    SqliteDB,
    AnySqliteType,
    vantage_sql::sqlite::vista::register_rule_conditions
);
/// SQLite stores a NULL in a text primary key, so an insert under a relation
/// rule can write a row whose id comes back NULL. That row can't be checked
/// at commit, so the commit is refused even when the caller catches the
/// insert's error, and even though `public` alone would fit the rule.
#[cfg(all(feature = "vista", feature = "rhai"))]
#[tokio::test]
async fn a_row_without_an_id_refuses_the_commit() {
    use relation_rule_inserts::*;

    let db = setup(&[]).await;
    run(
        &db,
        "CREATE TABLE IF NOT EXISTS ri_note (id TEXT PRIMARY KEY, name TEXT)",
    )
    .await;
    let tx = Transaction::new();
    let notes = Table::<SqliteDB, EmptyEntity>::new("ri_note", db.in_transaction(&tx).unwrap())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_many("assignees", "task_id", assignee);
    let notes = ruled(notes, RULE);

    let err = notes
        .insert_return_id_value(&task("public"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no usable id"), "{err}");
    let err = tx.commit().await.unwrap_err();
    assert!(
        err.to_string()
            .contains("couldn't be checked against its rule"),
        "{err}"
    );
}

rhai_concat_tests!(
    SqliteDB,
    AnySqliteType,
    vantage_sql::sqlite::statements::SqliteSelect,
    vantage_sql::sqlite::statements::select::join::SqliteSelectJoin,
    vantage_sql::condition::SqliteCondition,
    r#""a" || {} || "b""#
);
