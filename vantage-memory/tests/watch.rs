use std::time::Duration;

use ciborium::Value as CborValue;
use futures_util::StreamExt;
use vantage_dataset::InsertableValueSet;
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_vista::{FilterOp, VistaChange, VistaFactory};

const T: &str = "name: t\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  status: { type: string }\n";

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}
fn status(s: &str) -> vantage_types::Record<CborValue> {
    [("status".to_string(), text(s))].into_iter().collect()
}

async fn next(s: &mut vantage_vista::VistaChangeStream) -> VistaChange {
    tokio::time::timeout(Duration::from_secs(2), s.next())
        .await
        .expect("change")
        .expect("open")
        .unwrap()
}

async fn nothing(s: &mut vantage_vista::VistaChangeStream) {
    assert!(
        tokio::time::timeout(Duration::from_millis(150), s.next())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn store_writes_reach_an_unfiltered_watch() {
    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    let mut w = v.watch().await.unwrap();
    let t = store.table("t");
    t.upsert("a", status("Open"));
    assert!(matches!(next(&mut w).await, VistaChange::Inserted { id, .. } if id == "a"));
    t.patch("a", &status("Closed"));
    assert!(matches!(next(&mut w).await, VistaChange::Updated { id, .. } if id == "a"));
    t.delete("a");
    assert!(matches!(next(&mut w).await, VistaChange::Deleted { id } if id == "a"));
}

/// A change carries no binary cells, as a list doesn't.
#[tokio::test]
async fn a_watch_leaves_binary_columns_out() {
    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone())
        .from_yaml(
            "name: f\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
             status: { type: string }\n  content: { type: binary }\n",
        )
        .unwrap();
    let mut w = v.watch().await.unwrap();
    let mut row = status("Open");
    row.insert("content".to_string(), CborValue::Bytes(vec![1]));
    store.table("f").upsert("a", row);
    match next(&mut w).await {
        VistaChange::Inserted { value, .. } => {
            assert_eq!(value.get("status"), Some(&text("Open")));
            assert!(!value.contains_key("content"), "{value:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_filtered_watch_sees_rows_enter_stay_and_leave() {
    let store = MemoryStore::new();
    let mut v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    v.add_condition("status", FilterOp::Eq, text("Open"))
        .unwrap();
    let mut w = v.watch().await.unwrap();
    let t = store.table("t");

    t.upsert("a", status("Closed"));
    nothing(&mut w).await;
    t.patch("a", &status("Open"));
    assert!(matches!(next(&mut w).await, VistaChange::Inserted { id, .. } if id == "a"));

    t.patch(
        "a",
        &[("note".to_string(), text("n"))].into_iter().collect(),
    );
    assert!(matches!(next(&mut w).await, VistaChange::Updated { id, .. } if id == "a"));

    t.patch("a", &status("Closed"));
    assert!(matches!(next(&mut w).await, VistaChange::Deleted { id } if id == "a"));
    t.patch("a", &status("Held"));
    t.delete("a");
    nothing(&mut w).await;
}

#[tokio::test]
async fn a_filtered_watch_sees_a_matching_row_deleted() {
    let store = MemoryStore::new();
    let t = store.table("t");
    t.upsert("a", status("Open"));
    t.upsert("b", status("Closed"));
    let mut v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    v.add_condition("status", FilterOp::Eq, text("Open"))
        .unwrap();
    let mut w = v.watch().await.unwrap();
    t.delete("b");
    nothing(&mut w).await;
    t.delete("a");
    assert!(matches!(next(&mut w).await, VistaChange::Deleted { id } if id == "a"));
}

#[tokio::test]
async fn leaving_quiet_after_quiet_writes_invalidates() {
    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    let mut w = v.watch().await.unwrap();
    let t = store.table("t");
    t.set_quiet(true);
    t.upsert("a", status("Open"));
    nothing(&mut w).await;
    t.set_quiet(false);
    assert!(matches!(next(&mut w).await, VistaChange::Invalidated));
    nothing(&mut w).await;
}

#[tokio::test]
async fn a_lagging_watch_is_invalidated() {
    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    let mut w = v.watch().await.unwrap();
    let t = store.table("t");
    for i in 0..5000 {
        t.upsert(&i.to_string(), status("x"));
    }
    let mut saw_invalidated = false;
    while let Ok(Some(c)) = tokio::time::timeout(Duration::from_millis(300), w.next()).await {
        if matches!(c.unwrap(), VistaChange::Invalidated) {
            saw_invalidated = true;
            break;
        }
    }
    assert!(saw_invalidated);
}

#[tokio::test]
async fn vista_writes_reach_the_watch() {
    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    let mut w = v.watch().await.unwrap();
    v.insert_return_id_value(&status("Open")).await.unwrap();
    assert!(matches!(next(&mut w).await, VistaChange::Inserted { .. }));
}

#[tokio::test]
async fn a_child_write_invalidates_a_watched_parent_with_a_rollup() {
    use vantage_memory::prelude::*;
    use vantage_memory::{MemoryDB, MemoryRollup};
    use vantage_table::prelude::*;
    use vantage_table::table::RollupOp;
    use vantage_types::EmptyEntity;

    let store = MemoryStore::new();
    let ledger = store.table("txn");
    let investors =
        Table::<MemoryDB, EmptyEntity>::new("investor", MemoryDB::from_store(store.clone()))
            .with_id_column("id")
            .with_column_of::<String>("name")
            .with_memory_rollup(
                MemoryRollup::new("cash", "txn", "investor", RollupOp::Sum).with_source("amount"),
            );
    let v = MemoryVistaFactory::new(store.clone())
        .from_table(investors)
        .unwrap();
    store.table("investor").upsert("v1", status("x"));
    let mut w = v.watch().await.unwrap();

    let deposit: vantage_types::Record<CborValue> = [
        ("investor".to_string(), text("v1")),
        ("amount".to_string(), CborValue::Integer(5.into())),
    ]
    .into_iter()
    .collect();
    ledger.upsert("t1", deposit);
    assert!(matches!(next(&mut w).await, VistaChange::Invalidated));
    store.table("investor").patch("v1", &status("y"));
    assert!(matches!(next(&mut w).await, VistaChange::Invalidated));
}

#[tokio::test]
async fn typed_writes_reach_the_watch() {
    use vantage_memory::MemoryDB;
    use vantage_memory::prelude::*;
    use vantage_table::prelude::*;
    use vantage_types::EmptyEntity;

    let store = MemoryStore::new();
    let v = MemoryVistaFactory::new(store.clone()).from_yaml(T).unwrap();
    let mut w = v.watch().await.unwrap();
    let db = MemoryDB::from_store(store);
    let t = Table::<MemoryDB, EmptyEntity>::new("t", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("status");
    let r: vantage_types::Record<AnyMemoryType> =
        [("status".to_string(), AnyMemoryType::from("Open"))]
            .into_iter()
            .collect();
    db.insert_table_value(&t, &"a".to_string(), &r)
        .await
        .unwrap();
    assert!(matches!(next(&mut w).await, VistaChange::Inserted { id, .. } if id == "a"));
    db.patch_table_value(&t, &"a".to_string(), &r)
        .await
        .unwrap();
    nothing(&mut w).await;
    db.delete_table_value(&t, &"a".to_string()).await.unwrap();
    assert!(matches!(next(&mut w).await, VistaChange::Deleted { id } if id == "a"));
}
