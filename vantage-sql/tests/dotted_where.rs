//! A dotted condition into a declared JSON column filters in Postgres, with
//! the rows memory picks for the same condition. Requires PostgreSQL on
//! `postgres://vantage:vantage@localhost:5433/vantage`
//! (`scripts/postgres/start.sh`).

#![cfg(all(feature = "postgres", feature = "vista"))]

use ciborium::Value as CborValue;
use vantage_dataset::prelude::*;
use vantage_sql::postgres::PostgresDB;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_vista::{Condition, FilterOp, Vista, VistaMetadata};

const PG_URL: &str = "postgres://vantage:vantage@localhost:5433/vantage";

/// Table `events_<suffix>` with a JSONB `payload` per row.
async fn events(suffix: &str) -> (PostgresDB, String) {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = format!("dotted_events_{suffix}");
    for sql in [
        format!("DROP TABLE IF EXISTS \"{name}\""),
        format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, payload JSONB)"),
        format!(
            "INSERT INTO \"{name}\" VALUES \
             ('e1', '{{\"data\": {{\"type\": \"image.uploaded\", \"size\": 5}}}}'), \
             ('e2', '{{\"data\": {{\"type\": \"image.deleted\", \"size\": 7}}}}'), \
             ('e3', '{{\"data\": {{\"size\": 5}}}}'), \
             ('e4', NULL)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }
    (db, name)
}

fn vista(db: &PostgresDB, name: &str) -> Vista {
    let table = Table::<PostgresDB, EmptyEntity>::new(name, db.clone())
        .with_id_column("id")
        .with_column_of::<serde_json::Value>("payload");
    db.vista_factory().from_table(table).unwrap()
}

/// The ids `condition` picks in Postgres, and the ids it picks when the
/// whole table is read and the condition evaluated in memory.
async fn native_and_in_memory(vista: &Vista, condition: Condition) -> (Vec<String>, Vec<String>) {
    let narrowed = vista
        .clone()
        .with_condition(&condition.column, condition.op, condition.value.clone())
        .unwrap();
    let mut native: Vec<String> = narrowed.list_values().await.unwrap().into_keys().collect();
    native.sort();
    let metadata = vista
        .columns()
        .values()
        .fold(VistaMetadata::new(), |m, c| m.with_column(c.clone()));
    let mut in_memory: Vec<String> = vista
        .list_values()
        .await
        .unwrap()
        .into_iter()
        .filter(|(_, row)| condition.matches(row, &metadata))
        .map(|(id, _)| id)
        .collect();
    in_memory.sort();
    (native, in_memory)
}

#[tokio::test]
async fn a_dotted_where_into_a_jsonb_column_filters_natively() {
    let (db, name) = events("native").await;
    let vista = vista(&db, &name);

    let by_type = vista
        .clone()
        .with_condition("payload.data.type", FilterOp::Eq, "image.uploaded")
        .unwrap();
    let query = by_type.preview().query.unwrap();
    assert!(
        query.contains(r#""payload" -> 'data' ->> 'type' = "#),
        "the path is read in SQL: {query}"
    );

    for condition in [
        Condition::new("payload.data.type", FilterOp::Eq, "image.uploaded"),
        Condition::new(
            "payload.data.size",
            FilterOp::Eq,
            CborValue::Integer(5.into()),
        ),
        Condition::new("payload.data.type", FilterOp::Is, CborValue::Null),
        Condition::new(
            "payload.data.type",
            FilterOp::InSet,
            CborValue::Array(vec!["image.deleted".into(), "x".into()]),
        ),
    ] {
        let (native, in_memory) = native_and_in_memory(&vista, condition.clone()).await;
        assert_eq!(native, in_memory, "{condition:?}");
        assert!(!native.is_empty(), "{condition:?} picks some rows");
    }
}

#[tokio::test]
async fn a_dotted_where_on_an_imported_column_is_still_refused() {
    let (db, name) = events("imported").await;
    // `payload.kind` is a column of its own (an imported one projects under
    // such a name), not a path into `payload`.
    let table = Table::<PostgresDB, EmptyEntity>::new(&name, db.clone())
        .with_id_column("id")
        .with_column_of::<serde_json::Value>("payload")
        .with_column_of::<String>("payload.kind");
    let vista = db.vista_factory().from_table(table).unwrap();

    let err = vista
        .clone()
        .with_condition("payload.kind", FilterOp::Eq, "a")
        .unwrap_err();
    assert!(err.is_unimplemented(), "{err:?}");

    // A path into a column that isn't JSON is refused as before.
    let id = vista
        .clone()
        .with_condition("id.first", FilterOp::Eq, "a")
        .unwrap_err();
    assert!(id.is_unimplemented(), "{id:?}");
}
