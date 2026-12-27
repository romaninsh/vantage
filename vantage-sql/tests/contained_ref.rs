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
async fn events(name: &str) -> Vista {
    let db = PostgresDB::connect(PG_URL).await.unwrap();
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
            |db| {
                Table::new("tag", db)
                    .with_column_of::<String>("name")
                    .with_column_of::<chrono::TimeDelta>("kept")
            },
            None,
        )
        .with_contained_one("data", "data", |db| {
            Table::new("data", db).with_column_of::<String>("type")
        });
    db.vista_factory().from_table(table).unwrap()
}

fn narrowed(vista: Vista, script: &str) -> vantage_core::Result<Vista> {
    let host = Host::builder(Limits::background())
        .vocab_fn(vantage_sql::postgres::vista::register_rule_conditions)
        .vocab(DataVocab::new(Terminals::Describe))
        .vocab_fn(|engine| {
            engine.register_fn("two_hours", || chrono::TimeDelta::hours(2));
        })
        .build();
    eval_modify_script(&host, script, vista)
}

async fn ids(vista: Vista, script: &str) -> (Vec<String>, String) {
    let narrowed = narrowed(vista, script).unwrap();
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

/// Compared as text, `is_not "2h"` would let a record of `PT2H` through.
#[tokio::test]
async fn a_contained_duration_is_refused_in_a_condition() {
    let vista = events("contained_ref_lengths").await;
    let script = |test: &str| format!(r#"self.where(|t| t.ref("tags").where({test}).exists())"#);
    for test in [
        r#""kept", "2h""#,
        r#""kept", two_hours()"#,
        r#""kept", 90"#,
        r#""kept", """#,
        r#""kept", ()"#,
        r#""kept", "is", "2h""#,
        r#""kept", "is", """#,
        r#""kept", "is", null()"#,
        r#""kept", "is_not", "2h""#,
        r#""kept", "is_not", """#,
        r#""kept", "is_not", null()"#,
        r#""kept", "in", ["2h"]"#,
        r#""kept", "in", ["", "1h"]"#,
        r#""kept", "in", []"#,
        r#""kept", "gt", "2h""#,
    ] {
        let err = narrowed(vista.clone(), &script(test)).expect_err(test);
        let err = format!("{err:?}");
        let wanted = "`kept` is a duration inside a JSON column, which a rule can't compare by \
                      length; keep its seconds in an `int` column";
        assert!(err.contains(wanted), "{test}: {err}");
    }
    for (test, wanted) in [
        (r#""name", "urgent""#, &["e1"][..]),
        (r#""name", "is_not", "low""#, &["e1"]),
        (r#""name", "in", ["low"]"#, &["e1", "e2"]),
    ] {
        assert_eq!(ids(vista.clone(), &script(test)).await.0, wanted, "{test}");
    }
}

#[tokio::test]
async fn ref_on_contains_many_matches_any_element() {
    let vista = events("contained_ref_events").await;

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

    // Without a match every event is left, so a value that is missing has to
    // be refused.
    let without =
        |test: &str| format!(r#"self.where(|t| t.ref("tags").where({test}).exists() == false)"#);
    let (not_urgent, _) = ids(vista.clone(), &without(r#""name", "urgent""#)).await;
    assert_eq!(not_urgent, ["e2", "e3", "e4"]);
    let missing = without(r#""name", "in", [()]"#);
    let err = narrowed(vista.clone(), &missing).expect_err("a missing value");
    let err = format!("{err:?}");
    assert!(err.contains("the value is empty"), "{err}");

    let (uploaded, _) = ids(
        vista,
        r#"self.where(|t| t.ref("data").where("type", "image.uploaded").exists())"#,
    )
    .await;
    assert_eq!(uploaded, ["e1", "e4"], "contains_one: its one record");
}
