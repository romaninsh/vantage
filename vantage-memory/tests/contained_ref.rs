//! `t.ref(rel)` in a rule closure over a contained relation: the records a
//! row holds in a column, evaluated on the decoded value.

use ciborium::Value as CborValue;
use vantage_memory::prelude::*;
use vantage_memory::register_memory_rule_vocab;
use vantage_rhai::{Env, Host, Limits};
use vantage_table::prelude::*;
use vantage_table::rule::{RuleCodec, TableRuleTarget};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

type T = Table<MemoryDB, EmptyEntity>;

fn ruled(table: T, script: &str) -> T {
    let host = Host::builder(Limits::background())
        .vocab_fn(register_rule_vocab)
        .vocab_fn(register_memory_rule_vocab)
        .build();
    let codec = RuleCodec {
        to_cbor: |v: AnyMemoryType| v.value().clone(),
        from_cbor: AnyMemoryType::untyped,
        id_cbor: |id: &String| CborValue::Text(id.clone()),
    };
    let target = TableRuleTarget::new(table, codec);
    let handle = RuleHandle::new(Box::new(target.clone()));
    eval_rule_script(&host, script, Env::new(), &handle).unwrap();
    target.into_table()
}

fn map(pairs: &[(&str, &str)]) -> CborValue {
    CborValue::Map(
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    CborValue::Text(k.to_string()),
                    CborValue::Text(v.to_string()),
                )
            })
            .collect(),
    )
}

/// e1 tagged urgent and low, uploaded; e2 tagged low, deleted; e3 with no
/// tags and no data.
fn events() -> T {
    let db = MemoryDB::new();
    let rows = [
        (
            "e1",
            CborValue::Array(vec![map(&[("name", "urgent")]), map(&[("name", "low")])]),
            map(&[("type", "image.uploaded")]),
        ),
        (
            "e2",
            CborValue::Array(vec![map(&[("name", "low")])]),
            map(&[("type", "image.deleted")]),
        ),
        ("e3", CborValue::Array(vec![]), CborValue::Null),
    ];
    for (id, tags, data) in rows {
        let row: Record<CborValue> = [("tags".to_string(), tags), ("data".to_string(), data)]
            .into_iter()
            .collect();
        db.store().table("events").upsert(id, row);
    }
    Table::new("events", db)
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
        })
}

async fn ids(script: &str) -> Vec<String> {
    let table = ruled(events(), script);
    let rows = table.data_source().list_table_values(&table).await.unwrap();
    let mut ids: Vec<String> = rows.into_keys().collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn ref_on_contains_many_matches_any_element() {
    assert_eq!(
        ids(r#"table.where(|t| t.ref("tags").where("name", "urgent").exists());"#).await,
        ["e1"]
    );
    assert_eq!(
        ids(r#"table.where(|t| t.ref("tags").where("name", "low").exists());"#).await,
        ["e1", "e2"]
    );
    assert_eq!(
        ids(r#"table.where(|t| !t.ref("tags").exists());"#).await,
        ["e3"],
        "an empty array has no element"
    );
    assert_eq!(
        ids(r#"table.where(|t| t.ref("data").where("type", "image.uploaded").exists());"#).await,
        ["e1"],
        "contains_one: its one record"
    );
}
