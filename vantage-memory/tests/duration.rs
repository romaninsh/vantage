//! `vantage_vista::contract::check_durations` over a memory table, which reads and seeds past the
//! vista through the store, and the totals the contract doesn't reach.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use futures_util::StreamExt;
use vantage_core::Result;
use vantage_dataset::traits::{ReadableValueSet, WritableValueSet};
use vantage_memory::{
    AnyMemoryType, MemoryCondition, MemoryDB, MemoryRollup, MemoryRollupExt, MemoryStore,
    MemoryVistaFactory, MemoryVistaSpec,
};
use vantage_rhai::rhai::Dynamic;
use vantage_rhai::{Env, Host, Limits};
use vantage_table::rule::{RuleCodec, TableRuleTarget};
use vantage_table::table::{RollupOp, Table};
use vantage_table::traits::table_source::TableSource;
use vantage_types::temporal::{TAG_DURATION, duration};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::contract::{DurationFixture, Foreign, Stored, check_durations};
use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};
use vantage_vista::{Capability, FilterOp, SortDirection, Vista, VistaChange, VistaFactory};

const TASK: &str = r#"
name: task
id_column: id
columns:
  id: { type: string, flags: [id, orderable] }
  len: { type: duration, flags: [orderable] }
"#;

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn int(n: i64) -> CborValue {
    CborValue::Integer(n.into())
}

fn tagged(tag: u64, value: CborValue) -> CborValue {
    CborValue::Tag(tag, Box::new(value))
}

fn seconds(n: i64) -> CborValue {
    duration(&TimeDelta::seconds(n))
}

fn row(cells: &[(&str, CborValue)]) -> Record<CborValue> {
    cells
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

/// The typed table a caller sums.
fn tasks(store: &MemoryStore) -> Table<MemoryDB, EmptyEntity> {
    let spec: MemoryVistaSpec = serde_yaml_ng::from_str(TASK).expect("the spec parses");
    MemoryVistaFactory::new(store.clone())
        .table_from_spec(&spec)
        .expect("the table builds")
}

/// `op` of `len` as a roll-up on row `all`, declared a duration, over the tasks whose `grp` is
/// `all`.
async fn rolled_up(store: &MemoryStore, op: RollupOp) -> Result<CborValue> {
    store.table("grp").upsert("all", Record::new());
    let groups = Table::<MemoryDB, EmptyEntity>::new("grp", MemoryDB::from_store(store.clone()))
        .with_id_column("id")
        .with_column_of::<TimeDelta>("total")
        .with_memory_rollup(MemoryRollup::new("total", "task", "grp", op).with_source("len"));
    let rows = groups.data_source().list_table_values(&groups).await?;
    Ok(rows["all"]["total"].value().clone())
}

/// Keeps the last table's store.
#[derive(Default)]
struct Fixture(Mutex<MemoryStore>);

impl Fixture {
    fn store(&self) -> MemoryStore {
        self.0.lock().unwrap().clone()
    }

    fn seed(&self, id: &str, len: CborValue) {
        self.store().table("task").upsert(id, row(&[("len", len)]));
    }
}

#[async_trait]
impl DurationFixture for Fixture {
    async fn fresh(&self) -> Vista {
        let store = MemoryStore::new();
        *self.0.lock().unwrap() = store.clone();
        MemoryVistaFactory::new(store)
            .from_yaml(TASK)
            .expect("task spec builds")
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, id: &str) -> Result<Stored> {
        let row = self.store().table("task").get(id);
        let len = row.and_then(|r| r.get("len").cloned());
        Ok(Stored::Carrier(len.unwrap_or(CborValue::Null)))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        let millis = CborValue::Map(vec![(int(1), int(7200)), (int(-3), int(500))]);
        let foreign = [
            (tagged(14, CborValue::Array(vec![int(7200)])), seconds(7200)),
            (tagged(13, text("10h")), seconds(36_000)),
            (text("PT45M"), seconds(2700)),
            (
                tagged(TAG_DURATION, millis),
                duration(&TimeDelta::milliseconds(7_200_500)),
            ),
            (CborValue::Null, CborValue::Null),
        ];
        Ok(foreign
            .into_iter()
            .enumerate()
            .map(|(i, (written, reads_as))| {
                self.seed(&format!("f{i}"), written.clone());
                Foreign::new("len", format!("{written:?}"), reads_as)
            })
            .collect())
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        self.seed("u0", text("1 mon"));
        Ok(Some("1 mon".to_string()))
    }

    /// The typed table has no `avg`; a roll-up does.
    async fn total(&self, _vista: &Vista, op: &str) -> Result<Option<CborValue>> {
        let store = self.store();
        let table = tasks(&store);
        let (db, len) = (table.data_source(), &table["len"]);
        let total = match op {
            "sum" => db.get_table_sum(&table, len).await?,
            "min" => db.get_table_min(&table, len).await?,
            "max" => db.get_table_max(&table, len).await?,
            _ => {
                let tasks = store.table("task");
                for id in table.data_source().list_table_values(&table).await?.keys() {
                    tasks.patch(id, &row(&[("grp", text("all"))]));
                }
                return rolled_up(&store, RollupOp::Avg).await.map(Some);
            }
        };
        Ok(Some(total.into_value()))
    }
}

#[tokio::test]
async fn memory_durations_contract() {
    let fixture = Fixture::default();
    let vista = fixture.fresh().await;
    for capability in [
        Capability::Insert,
        Capability::Update,
        Capability::FilterOps,
        Capability::Order,
        Capability::Window,
        Capability::ConfineWrites,
    ] {
        assert!(vista.capabilities().has(capability), "{capability:?}");
    }
    assert!(!vista.capabilities().has(Capability::Cursor));
    check_durations(&fixture).await;
}

/// Rows written past the vista hold 2h as text and as tag 14, 3h as tag 13 and a cleared field;
/// 1h came through the vista. Dates beside them are written past it too.
async fn mixed(memory: &str) -> (MemoryStore, Vista) {
    let store = MemoryStore::new();
    let due = "  due: { type: date, flags: [orderable] }\n";
    let vista = MemoryVistaFactory::new(store.clone())
        .from_yaml(&format!("{TASK}{due}{memory}"))
        .expect("task spec builds");
    let one = row(&[("len", text("1h")), ("due", text("2026-01-04"))]);
    vista.insert_value("one", &one).await.unwrap();
    for (id, len, due) in [
        ("three", tagged(13, text("180m")), "2026-01-03"),
        ("two", text("PT2H"), "2026-01-02"),
        (
            "pair",
            tagged(14, CborValue::Array(vec![int(7200)])),
            "2026-01-01",
        ),
        ("none", text(""), "2026-01-05"),
    ] {
        let task = row(&[("len", len), ("due", text(due))]);
        store.table("task").upsert(id, task);
    }
    (store, vista)
}

async fn ids(vista: &Vista) -> Vec<String> {
    vista.list_values().await.unwrap().into_keys().collect()
}

#[tokio::test]
async fn a_row_written_past_the_vista_is_found_by_what_it_shows() {
    for memory in ["", "memory: { indexed: [len] }\n"] {
        let (store, vista) = mixed(memory).await;
        let hours = |n: i64| seconds(n * 3600);
        for (op, value, wanted) in [
            (FilterOp::Eq, text("120m"), &["two", "pair"][..]),
            (FilterOp::Ne, hours(2), &["one", "three"]),
            (FilterOp::Gt, hours(1), &["three", "two", "pair"]),
            (FilterOp::Lte, hours(2), &["one", "two", "pair"]),
            (FilterOp::Eq, CborValue::Null, &["none"]),
            (
                FilterOp::InSet,
                CborValue::Array(vec![hours(1), text("3h")]),
                &["one", "three"],
            ),
        ] {
            let found = vista.clone().with_condition("len", op, value).unwrap();
            assert_eq!(ids(&found).await, wanted, "{op:?}");
            assert_eq!(found.count().await.unwrap(), wanted.len() as i64, "{op:?}");
        }

        let by_len = vista.clone().with_order("len", SortDirection::Descending);
        let by_len = by_len.unwrap();
        assert_eq!(ids(&by_len).await, ["three", "two", "pair", "one", "none"]);
        let page = by_len.fetch_window(1, 3).await.unwrap();
        let page: Vec<_> = page.rows.iter().map(|(id, r)| (&**id, &r["len"])).collect();
        let (one, two) = (hours(1), hours(2));
        assert_eq!(page, [("two", &two), ("pair", &two), ("one", &one)]);

        // Dates keep finding theirs.
        let early = vista
            .clone()
            .with_condition("due", FilterOp::Lt, text("2026-01-03"));
        assert_eq!(ids(&early.unwrap()).await, ["two", "pair"]);
        for (dir, wanted) in [
            (
                SortDirection::Ascending,
                ["pair", "two", "three", "one", "none"],
            ),
            (
                SortDirection::Descending,
                ["none", "one", "three", "two", "pair"],
            ),
        ] {
            let by_due = vista.clone().with_order("due", dir).unwrap();
            assert_eq!(ids(&by_due).await, wanted);
            let mut paged = Vec::new();
            for offset in [0, 2, 4] {
                let page = by_due.fetch_window(offset, 2).await.unwrap();
                paged.extend(page.rows.into_iter().map(|(id, _)| id));
            }
            assert_eq!(paged, wanted);
        }

        let table =
            tasks(&store).with_condition(MemoryCondition::cmp("len", FilterOp::Gt, text("1h")));
        let (db, len) = (table.data_source(), &table["len"]);
        let sum = db.get_table_sum(&table, len).await.unwrap();
        assert_eq!(sum.into_value(), hours(7));
        let min = db.get_table_min(&table, len).await.unwrap();
        assert_eq!(min.into_value(), hours(2));

        for (rule, wanted) in [
            (r#"table.where("len", "120m");"#, &["two", "pair"][..]),
            (r#"table.where("len", two);"#, &["two", "pair"]),
            (
                r#"table.where("len", "in", ["60m", two]);"#,
                &["one", "two", "pair"],
            ),
        ] {
            let rows = ruled(tasks(&store), rule).unwrap().list_values().await;
            assert_eq!(rows.unwrap().keys().collect::<Vec<_>>(), wanted, "{rule}");
        }
        for rule in [
            r#"table.where("len", 90);"#,
            r#"table.where("len", "in", [two, 90]);"#,
        ] {
            let e = format!("{:?}", ruled(tasks(&store), rule).unwrap_err());
            assert!(e.contains("`len`") && e.contains("90"), "{e}");
        }
    }
}

/// `table` as `script` narrows it, where `two` is a `Duration` of two hours.
fn ruled(
    table: Table<MemoryDB, EmptyEntity>,
    script: &str,
) -> Result<Table<MemoryDB, EmptyEntity>> {
    let host = Host::builder(Limits::background())
        .vocab_fn(register_rule_vocab)
        .build();
    let codec = RuleCodec {
        to_cbor: |v: AnyMemoryType| v.into_value(),
        from_cbor: AnyMemoryType::untyped,
        id_cbor: |id: &String| text(id),
    };
    let target = TableRuleTarget::new(table, codec);
    let handle = RuleHandle::new(Box::new(target.clone()));
    let env = Env::new().var("two", Dynamic::from(TimeDelta::hours(2)));
    eval_rule_script(&host, script, env, &handle)?;
    Ok(target.into_table())
}

/// Through a vista, and through a typed table narrowed by the text itself.
#[tokio::test]
async fn a_narrowed_set_takes_a_foreign_row_back() {
    let (store, vista) = mixed("").await;
    let narrowed = vista
        .clone()
        .with_condition("len", FilterOp::Eq, text("120m"))
        .unwrap();
    for id in ["two", "pair"] {
        // Reaches the check with the cell as it was written.
        let due = row(&[("due", text("2026-02-01"))]);
        narrowed.patch_value(id, &due).await.unwrap();
        let read = narrowed.get_value(id).await.unwrap().expect("in the set");
        assert_eq!(read["len"], seconds(7200));
        narrowed.replace_value(id, &read).await.unwrap();
        let moved = narrowed.patch_value(id, &row(&[("len", text("3h"))])).await;
        assert!(moved.unwrap_err().is_conflict());
    }
    let outside = narrowed.replace_value("three", &row(&[])).await;
    assert!(outside.unwrap_err().is_conflict());

    let equals = MemoryCondition::cmp("len", FilterOp::Eq, text("180m"));
    let table = tasks(&store).with_condition(equals);
    let three = "three".to_string();
    let read = table.get_value(&three).await.unwrap();
    let mut read = read.expect("in the set");
    assert_eq!(*read["len"].value(), seconds(10_800));
    read.shift_remove("due");
    table.replace_value(&three, &read).await.unwrap();
    let new = "new".to_string();
    table.insert_value(&new, &Record::new()).await.unwrap();
    for id in ["three", "new"] {
        let stored = store.table("task").get(id).unwrap();
        assert_eq!(stored["len"], seconds(10_800), "{id}");
    }

    let long = vista.with_condition("len", FilterOp::Gt, text("1h"));
    long.unwrap().delete_all().await.unwrap();
    assert_eq!(store.table("task").ids(), ["one", "none"]);
}

#[tokio::test]
async fn a_watch_sees_a_foreign_row_enter_its_set() {
    let (store, vista) = mixed("").await;
    let long = vista.with_condition("len", FilterOp::Gt, text("2h"));
    let mut changes = long.unwrap().watch().await.unwrap();
    store
        .table("task")
        .upsert("two", row(&[("len", text("4h"))]));
    let change = tokio::time::timeout(Duration::from_secs(2), changes.next());
    match change.await.expect("a change").unwrap().unwrap() {
        VistaChange::Inserted { id, value } => {
            assert_eq!((&*id, &value["len"]), ("two", &seconds(14_400)));
        }
        other => panic!("{other:?}"),
    }
}

/// A row whose length didn't read was in no set, so repairing it is an arrival and deleting it is
/// nothing; the watch goes on.
#[tokio::test]
async fn a_watch_outlives_an_unreadable_row() {
    let (store, vista) = mixed("").await;
    let tasks = store.table("task");
    let len = |s: &str| row(&[("len", text(s))]);
    tasks.upsert("bad", len("1 mon"));
    tasks.upsert("worse", len("1 mon"));
    let long = vista.with_condition("len", FilterOp::Gt, text("2h"));
    let mut changes = long.unwrap().watch().await.unwrap();
    tasks.delete("worse");
    tasks.upsert("bad", len("3h"));
    tasks.upsert("new", len("4h"));
    for (wanted, hours) in [("bad", 3), ("new", 4)] {
        let change = tokio::time::timeout(Duration::from_secs(2), changes.next());
        match change.await.expect("a change").unwrap().unwrap() {
            VistaChange::Inserted { id, value } => {
                assert_eq!((&*id, &value["len"]), (wanted, &seconds(hours * 3600)));
            }
            other => panic!("{other:?}"),
        }
    }
}

/// The tag alone doesn't make a cell a length, nor the one form a length is returned in.
#[tokio::test]
async fn a_tagged_cell_is_read_before_it_counts() {
    let (store, vista) = mixed("").await;
    let millis = CborValue::Map(vec![(int(-3), int(500)), (int(1), int(7200))]);
    let odd = row(&[("len", tagged(TAG_DURATION, millis))]);
    store.table("task").upsert("odd", odd);
    let half = duration(&TimeDelta::milliseconds(7_200_500));
    let table = tasks(&store);
    let read = table.get_value("odd".to_string()).await.unwrap().unwrap();
    assert_eq!(*read["len"].value(), half);
    assert_eq!(
        *table.list_values().await.unwrap()["odd"]["len"].value(),
        half
    );

    let too_long = CborValue::Map(vec![(int(1), int(i64::MAX))]);
    let bad = row(&[("len", tagged(TAG_DURATION, too_long))]);
    store.table("task").upsert("bad", bad);
    for op in [FilterOp::Lt, FilterOp::Gt] {
        let set = vista.clone().with_condition("len", op, text("2h")).unwrap();
        for e in [
            set.list_values().await.map(|_| ()).unwrap_err(),
            set.count().await.map(|_| ()).unwrap_err(),
        ] {
            let e = e.to_string();
            assert!(
                e.contains("`len`") && e.contains("9223372036854775807"),
                "{e}"
            );
        }
    }
}

/// Leaving it out would hide it. A row that another condition leaves out isn't in question, and a
/// query that doesn't compare the length can still reach the row, to repair it.
#[tokio::test]
async fn a_filter_on_an_unreadable_length_fails_by_name() {
    let (store, vista) = mixed("").await;
    let bad = row(&[("len", text("1 mon")), ("due", text("2026-03-01"))]);
    store.table("task").upsert("bad", bad);
    // Only a value the caller gave is marked invalid: a server may quote that one back.
    let stored = vista.get_value("bad".to_string()).await.unwrap_err();
    assert!(!stored.is_invalid_value(), "{stored}");
    let given = vista
        .clone()
        .with_condition("len", FilterOp::Gt, text("1 mon"));
    assert!(given.err().unwrap().is_invalid_value());
    let long = vista
        .clone()
        .with_condition("len", FilterOp::Gt, text("2h"))
        .unwrap();
    for e in [
        long.list_values().await.map(|_| ()).unwrap_err(),
        long.count().await.map(|_| ()).unwrap_err(),
    ] {
        let e = e.to_string();
        assert!(e.contains("`len`") && e.contains("1 mon"), "{e}");
    }
    let early = long.with_condition("due", FilterOp::Lt, text("2026-02-01"));
    assert_eq!(ids(&early.unwrap()).await, ["three"]);
    // The same as one condition.
    let cmp = |column: &str, op, s: &str| MemoryCondition::cmp(column, op, text(s));
    let table = tasks(&store).with_condition(MemoryCondition::And(vec![
        cmp("len", FilterOp::Gt, "2h"),
        MemoryCondition::And(vec![cmp("due", FilterOp::Lt, "2026-02-01")]),
    ]));
    let both = table.list_values().await.unwrap();
    assert_eq!(both.keys().collect::<Vec<_>>(), ["three"]);
    assert_eq!(vista.count().await.unwrap(), 6);
    vista
        .patch_value("bad", &row(&[("len", text("30d"))]))
        .await
        .unwrap();
    assert_eq!(ids(&vista).await.len(), 6);
}

/// Zero and not the integer 0, which a duration column refuses; a mean or an extreme of nothing
/// is no length at all.
#[tokio::test]
async fn totals_over_no_rows() {
    let store = MemoryStore::new();
    let table = tasks(&store);
    let sum = table.data_source().get_table_sum(&table, &table["len"]);
    assert_eq!(sum.await.unwrap().into_value(), seconds(0));
    for (op, wanted) in [
        (RollupOp::Sum, seconds(0)),
        (RollupOp::Avg, CborValue::Null),
        (RollupOp::Max, CborValue::Null),
        (RollupOp::Count, int(0)),
    ] {
        assert_eq!(rolled_up(&store, op).await.unwrap(), wanted, "{op:?}");
    }
}

/// A sum past the longest duration is refused, though a mean of the same rows isn't, and neither
/// is a sum that only passes it on the way. A cell that isn't a duration fails every total.
#[tokio::test]
async fn totals_never_wrap_or_skip() {
    let total = async |lengths: &[CborValue], op: RollupOp| {
        let store = MemoryStore::new();
        for (i, len) in lengths.iter().enumerate() {
            let task = row(&[("grp", text("all")), ("len", len.clone())]);
            store.table("task").upsert(&i.to_string(), task);
        }
        rolled_up(&store, op).await
    };
    let (max, minute) = (duration(&TimeDelta::MAX), seconds(60));
    let both = [max.clone(), minute.clone()];
    let refused = total(&both, RollupOp::Sum).await.unwrap_err().to_string();
    assert!(refused.contains("`len`"), "{refused}");
    assert!(total(&both, RollupOp::Avg).await.is_ok());
    let back = [max.clone(), minute.clone(), seconds(-60)];
    assert_eq!(total(&back, RollupOp::Sum).await.unwrap(), max);
    for op in [RollupOp::Sum, RollupOp::Avg, RollupOp::Min, RollupOp::Max] {
        let refused = total(&[minute.clone(), text("soon")], op).await;
        let refused = refused.unwrap_err().to_string();
        assert!(
            refused.contains("`len`") && refused.contains("soon"),
            "{op:?}: {refused}"
        );
    }
}
