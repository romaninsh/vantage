//! `t.ref(rel)` in a closure over a contained relation: the records a JSON
//! column holds. Requires PostgreSQL on
//! `postgres://vantage:vantage@localhost:5433/vantage`
//! (`scripts/postgres/start.sh`).

#![cfg(all(feature = "postgres", feature = "vista", feature = "rhai"))]

use vantage_dataset::prelude::*;
use vantage_rhai::{Host, Limits};
use vantage_sql::postgres::PostgresDB;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_vista::Vista;
use vantage_vista::rhai::{DataVocab, Terminals, eval_modify_script};

const PG_URL: &str = "postgres://vantage:vantage@localhost:5433/vantage";

/// Events whose `tags` hold an array of `{ name }` and whose `data` holds
/// one `{ type }`.
async fn events() -> Vista {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = "contained_ref_events";
    for sql in [
        format!("DROP TABLE IF EXISTS \"{name}\""),
        format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, tags JSONB, data JSONB)"),
        format!(
            "INSERT INTO \"{name}\" VALUES \
             ('e1', '[{{\"name\": \"urgent\"}}, {{\"name\": \"low\"}}]', '{{\"type\": \"image.uploaded\"}}'), \
             ('e2', '[{{\"name\": \"low\"}}]', '{{\"type\": \"image.deleted\"}}'), \
             ('e3', '[]', NULL), \
             ('e4', NULL, '{{\"type\": \"image.uploaded\"}}')"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }
    let table = Table::<PostgresDB, EmptyEntity>::new(name, db.clone())
        .with_id_column("id")
        .with_column_of::<serde_json::Value>("tags")
        .with_column_of::<serde_json::Value>("data")
        .with_contained_many(
            "tags",
            "tags",
            |db| Table::new("tag", db).with_column_of::<String>("name"),
            None,
        )
        .with_contained_one("data", "data", |db| {
            Table::new("data", db).with_column_of::<String>("type")
        });
    db.vista_factory().from_table(table).unwrap()
}

async fn ids(vista: Vista, script: &str) -> (Vec<String>, String) {
    let host = Host::builder(Limits::background())
        .vocab_fn(vantage_sql::rhai_engine::relation::register_relation_vocab)
        .vocab(DataVocab::new(Terminals::Describe))
        .build();
    let narrowed = eval_modify_script(&host, script, vista).unwrap();
    let query = narrowed.preview().query.unwrap();
    let mut ids: Vec<String> = narrowed.list_values().await.unwrap().into_keys().collect();
    ids.sort();
    (ids, query)
}

/// A spec's `contained:` relation held at a path inside a JSON column, its
/// records declaring no columns, as a YAML table builds it.
#[tokio::test]
async fn ref_on_a_contained_path_from_a_spec() {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
    let name = "contained_ref_envelopes";
    for sql in [
        format!("DROP TABLE IF EXISTS \"{name}\""),
        format!("CREATE TABLE \"{name}\" (id TEXT PRIMARY KEY, payload JSONB)"),
        format!(
            "INSERT INTO \"{name}\" VALUES \
             ('e1', '{{\"tags\": [{{\"name\": \"urgent\"}}]}}'), \
             ('e2', '{{\"tags\": [{{\"name\": \"low\"}}]}}'), \
             ('e3', '{{}}')"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(db.pool())
            .await
            .unwrap();
    }
    let yaml = format!(
        "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  payload: {{ type: json }}\n\
         contained:\n  tags: {{ host_column: payload.tags, kind: contains_many, columns: {{}} }}\n"
    );
    use vantage_vista::VistaFactory as _;
    let vista = db.vista_factory().from_yaml(&yaml).unwrap();
    let (urgent, query) = ids(
        vista,
        r#"self.where(|t| t.ref("tags").where("name", "urgent").exists())"#,
    )
    .await;
    assert_eq!(urgent, ["e1"]);
    assert!(query.contains(r#""payload" -> 'tags'"#), "{query}");
}

#[tokio::test]
async fn ref_on_contains_many_matches_any_element() {
    let vista = events().await;

    let (urgent, query) = ids(
        vista.clone(),
        r#"self.where(|t| t.ref("tags").where("name", "urgent").exists())"#,
    )
    .await;
    assert_eq!(urgent, ["e1"]);
    assert!(
        query.contains("EXISTS (SELECT 1 FROM jsonb_array_elements("),
        "{query}"
    );

    let (low, _) = ids(
        vista.clone(),
        r#"self.where(|t| t.ref("tags").where("name", "low").exists())"#,
    )
    .await;
    assert_eq!(low, ["e1", "e2"]);

    let (tagged, _) = ids(vista.clone(), r#"self.where(|t| t.ref("tags").exists())"#).await;
    assert_eq!(
        tagged,
        ["e1", "e2"],
        "an empty or missing array has no element"
    );

    let (uploaded, _) = ids(
        vista,
        r#"self.where(|t| t.ref("data").where("type", "image.uploaded").exists())"#,
    )
    .await;
    assert_eq!(uploaded, ["e1", "e4"], "contains_one: its one record");
}
