//! `t.ref(rel)` in a rule closure over a contained relation: the records a
//! row holds in a column, evaluated on the decoded value.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_dataset::traits::ReadableValueSet;
use vantage_memory::prelude::*;
use vantage_memory::register_memory_rule_vocab;
use vantage_rhai::{Env, Host, Limits};
use vantage_table::prelude::*;
use vantage_table::rule::{RuleCodec, TableRuleTarget};
use vantage_types::{EmptyEntity, Record, temporal};
use vantage_vista::FilterOp;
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

/// Steps hold 2h in the carrier form, 30m and 2h as text, and one that is no length beside a 3h.
#[tokio::test]
async fn a_contained_duration_compares_by_length() {
    let two = temporal::duration(&TimeDelta::hours(2));
    let text = |s: &str| CborValue::Text(s.into());
    let step = |len: CborValue| CborValue::Map(vec![(text("len"), len)]);
    let db = MemoryDB::new();
    for (id, steps) in [
        ("e1", vec![step(two)]),
        ("e2", vec![step(text("PT30M"))]),
        ("e3", vec![step(text("120m"))]),
        ("e4", vec![step(text("soon")), step(text("3h"))]),
    ] {
        let row = [("steps".to_string(), CborValue::Array(steps))];
        db.store()
            .table("jobs")
            .upsert(id, row.into_iter().collect());
    }
    let jobs = Table::new("jobs", db)
        .with_id_column("id")
        .with_column_of::<serde_json::Value>("steps")
        .with_contained_many(
            "steps",
            "steps",
            |db| Table::new("step", db).with_column_of::<TimeDelta>("len"),
            None,
        );
    let over = |len: &str| {
        let script =
            format!(r#"table.where(|t| t.ref("steps").where("len", "gt", "{len}").exists());"#);
        ruled(jobs.clone(), &script)
    };
    let long = over("1h").list_values().await.unwrap();
    assert_eq!(long.keys().collect::<Vec<_>>(), ["e1", "e3", "e4"]);
    // Nothing else decides `e4`, so it can't be told.
    let e = over("4h").list_values().await.unwrap_err().to_string();
    assert!(e.contains("`len`") && e.contains("soon"), "{e}");

    // However the comparison is nested.
    let longer = |hours| {
        let than = temporal::duration(&TimeDelta::hours(hours));
        MemoryCondition::cmp("len", FilterOp::Gt, than)
    };
    let holds = |condition| MemoryCondition::Contains {
        path: "steps".to_string(),
        many: true,
        conditions: vec![condition],
    };
    let found = async |condition| {
        let rows = jobs.clone().with_condition(condition).list_values().await;
        rows.map(|rows| rows.into_keys().collect::<Vec<_>>())
    };
    let id = |id: &str| MemoryCondition::cmp("id", FilterOp::Eq, text(id));
    let readable = MemoryCondition::Not(Box::new(id("e4")));
    for (nested, wanted) in [
        (MemoryCondition::And(vec![longer(1)]), &["e1", "e3"][..]),
        (MemoryCondition::Or(vec![longer(1)]), &["e1", "e3"]),
        (MemoryCondition::Not(Box::new(longer(1))), &["e2"]),
    ] {
        let both = MemoryCondition::And(vec![readable.clone(), holds(nested)]);
        assert_eq!(found(both).await.unwrap(), wanted);
    }

    // `e4` is in doubt until something else holds, on either side.
    let doubt = holds(longer(4));
    for either in [[id("e4"), doubt.clone()], [doubt.clone(), id("e4")]] {
        let either = MemoryCondition::Or(either.to_vec());
        assert_eq!(found(either).await.unwrap(), ["e4"]);
    }
    let neither = MemoryCondition::Or(vec![doubt, id("e1")]);
    let e = found(neither).await.unwrap_err().to_string();
    assert!(e.contains("soon"), "{e}");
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
