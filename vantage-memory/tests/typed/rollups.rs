//! Roll-up columns computed by `MemoryDB`: an investor's cash is the sum of
//! its ledger's amounts.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_dataset::WritableValueSet;
use vantage_memory::prelude::*;
use vantage_memory::{MemoryDB, MemoryRollup, MemoryVistaFactory};
use vantage_table::prelude::*;
use vantage_table::table::RollupOp;
use vantage_types::temporal::duration;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{FilterOp, Transaction};

fn over_ledger(column: &str, op: RollupOp, source: Option<&str>) -> MemoryRollup {
    let rollup = MemoryRollup::new(column, "txn", "investor", op);
    match source {
        Some(source) => rollup.with_source(source),
        None => rollup,
    }
}

fn investors(db: &MemoryDB) -> Table<MemoryDB, EmptyEntity> {
    Table::new("investor", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_memory_rollup(over_ledger("cash", RollupOp::Sum, Some("amount")))
}

fn ledger(db: &MemoryDB) -> Table<MemoryDB, EmptyEntity> {
    Table::new("txn", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("investor")
        .with_column_of::<String>("kind")
        .with_column_of::<i64>("amount")
}

fn named(name: &str) -> Record<AnyMemoryType> {
    [("name".to_string(), AnyMemoryType::from(name))]
        .into_iter()
        .collect()
}

async fn post(db: &MemoryDB, id: &str, investor: &str, kind: &str, amount: i64) {
    let t = ledger(db);
    let row: Record<AnyMemoryType> = [
        ("investor".to_string(), AnyMemoryType::from(investor)),
        ("kind".to_string(), AnyMemoryType::from(kind)),
        ("amount".to_string(), AnyMemoryType::from(amount)),
    ]
    .into_iter()
    .collect();
    db.insert_table_value(&t, &id.to_string(), &row)
        .await
        .unwrap();
}

/// `v1` holds 100 - 30, `v2` 50, `v3` nothing.
async fn books() -> MemoryDB {
    let db = MemoryDB::new();
    let t = investors(&db);
    for id in ["v1", "v2", "v3"] {
        db.insert_table_value(&t, &id.to_string(), &named(id))
            .await
            .unwrap();
    }
    post(&db, "t1", "v1", "deposit", 100).await;
    post(&db, "t2", "v1", "hold", -30).await;
    post(&db, "t3", "v2", "deposit", 50).await;
    db
}

fn int(n: i64) -> CborValue {
    CborValue::Integer(n.into())
}

async fn cell(t: &Table<MemoryDB, EmptyEntity>, id: &str, column: &str) -> CborValue {
    let row = t.data_source().get_table_value(t, &id.to_string()).await;
    row.unwrap().unwrap()[column].value().clone()
}

async fn ids(t: &Table<MemoryDB, EmptyEntity>) -> Vec<String> {
    let rows = t.data_source().list_table_values(t).await.unwrap();
    rows.keys().cloned().collect()
}

#[tokio::test]
async fn a_rollup_sums_its_children() {
    let db = books().await;
    let t = investors(&db);
    let rows = t.data_source().list_table_values(&t).await.unwrap();
    assert_eq!(rows["v1"]["cash"].value(), &int(70));
    assert_eq!(rows["v2"]["cash"].value(), &int(50));
    assert_eq!(cell(&t, "v1", "cash").await, int(70));
}

#[tokio::test]
async fn a_rollup_with_conditions_filters_children() {
    let db = books().await;
    let deposits = over_ledger("deposits", RollupOp::Sum, Some("amount"))
        .with_conditions([MemoryCondition::cmp("kind", FilterOp::Eq, "deposit")]);
    let t = investors(&db).with_memory_rollup(deposits);
    assert_eq!(cell(&t, "v1", "deposits").await, int(100));
    assert_eq!(cell(&t, "v1", "cash").await, int(70));

    // A target's durations match and total by length, in whatever form a child or a condition
    // has them. The roll-up's own column isn't declared one.
    let text = |s: &str| CborValue::Text(s.into());
    let hours = |n| duration(&TimeDelta::hours(n));
    let canonical = [1, 3, 5].map(hours);
    let written = ["1h", "PT3H", "300m"].map(text);
    let mut found = Vec::new();
    for (children, condition) in [
        (&canonical, Some((FilterOp::Gt, text("2h")))),
        (&canonical, Some((FilterOp::Eq, text("3h")))),
        (&written, Some((FilterOp::Gt, hours(2)))),
        (&written, None),
    ] {
        let db = MemoryDB::new();
        db.store().table("investor").upsert("v1", Record::new());
        for (i, len) in children.iter().enumerate() {
            let row = [("investor", text("v1")), ("len", len.clone())];
            let row = row.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            db.store().table("txn").upsert(&i.to_string(), row);
        }
        let all = ledger(&db).with_column_of::<TimeDelta>("len");
        let condition = condition.map(|(op, v)| MemoryCondition::cmp("len", op, v));
        let mut narrowed = all.clone();
        if let Some(c) = condition.clone() {
            narrowed.add_condition(c);
        }
        let of = |column| over_ledger(column, RollupOp::Sum, Some("len"));
        let t = investors(&db)
            .with_memory_rollup(of("target").with_target(&narrowed))
            .with_memory_rollup(of("later").with_target(&all).with_conditions(condition));
        for column in ["target", "later"] {
            found.push(cell(&t, "v1", column).await);
        }
    }
    assert_eq!(found, [8, 8, 3, 3, 8, 8, 9, 9].map(hours));
}

#[tokio::test]
async fn count_and_sum_over_no_children_are_zero() {
    let db = books().await;
    let t = investors(&db)
        .with_memory_rollup(over_ledger("moves", RollupOp::Count, None))
        .with_memory_rollup(over_ledger("largest", RollupOp::Max, Some("amount")));
    let rows = t.data_source().list_table_values(&t).await.unwrap();
    assert_eq!(rows["v3"]["cash"].value(), &int(0));
    assert_eq!(rows["v3"]["moves"].value(), &int(0));
    assert_eq!(rows["v3"]["largest"].value(), &CborValue::Null);
    assert_eq!(rows["v1"]["moves"].value(), &int(2));
    assert_eq!(rows["v1"]["largest"].value(), &int(100));
}

#[tokio::test]
async fn a_rollup_moves_after_a_child_insert() {
    let db = books().await;
    let t = investors(&db);
    post(&db, "t4", "v2", "hold", -20).await;
    assert_eq!(cell(&t, "v2", "cash").await, int(30));
}

#[tokio::test]
async fn a_rollup_sees_the_open_transaction() {
    let db = books().await;
    let tx = Transaction::new();
    let joined = db.in_transaction(&tx).unwrap();
    post(&joined, "t5", "v1", "hold", -70).await;

    assert_eq!(cell(&investors(&joined), "v1", "cash").await, int(0));
    assert_eq!(cell(&investors(&db), "v1", "cash").await, int(70));
    tx.commit().await.unwrap();
    assert_eq!(cell(&investors(&db), "v1", "cash").await, int(0));
}

#[tokio::test]
async fn a_written_rollup_value_is_ignored_on_read() {
    let db = books().await;
    let t = investors(&db);
    let mut fixture = named("v1");
    fixture.insert("cash".into(), AnyMemoryType::from(999_i64));
    db.replace_table_value(&t, &"v1".to_string(), &fixture)
        .await
        .unwrap();
    assert!(db.store().table("investor").get("v1").unwrap()["cash"] == int(999));
    assert_eq!(cell(&t, "v1", "cash").await, int(70));
}

#[tokio::test]
async fn a_delete_on_a_set_narrowed_by_a_rollup_deletes_the_row() {
    let db = books().await;
    let mut poor = investors(&db);
    poor.add_condition(poor["cash"].lt(60));
    let ds = poor.data_source();
    ds.delete_table_value(&poor, &"v2".to_string())
        .await
        .unwrap();
    ds.delete_table_value(&poor, &"v1".to_string())
        .await
        .unwrap();
    assert_eq!(db.store().table("investor").ids(), ["v1", "v3"]);
}

#[tokio::test]
async fn a_patch_returns_the_computed_rollup_not_the_stored_value() {
    let db = books().await;
    let mut stored = (*db.store().table("investor").get("v1").unwrap()).clone();
    stored.insert("cash".into(), int(100));
    db.store().table("investor").upsert("v1", stored);
    let t = investors(&db);
    let patched = t
        .data_source()
        .patch_table_value(&t, &"v1".to_string(), &named("Vera"))
        .await
        .unwrap();
    assert_eq!(patched["cash"].value(), &int(70));
}

#[tokio::test]
async fn a_new_parent_returns_zero_for_its_sum_rollup() {
    let db = books().await;
    let t = investors(&db);
    let ds = t.data_source();
    let inserted = ds
        .insert_table_value(&t, &"v4".to_string(), &named("New"))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert_eq!(inserted["cash"].value(), &int(0));
    let replaced = ds
        .replace_table_value(&t, &"v4".to_string(), &named("Newer"))
        .await
        .unwrap();
    assert_eq!(replaced["cash"].value(), &int(0));
}

fn vista_rows(pairs: &[(&str, &str)]) -> indexmap::IndexMap<String, Record<CborValue>> {
    pairs
        .iter()
        .map(|(id, name)| {
            let row = [("name".to_string(), CborValue::Text(name.to_string()))];
            (id.to_string(), row.into_iter().collect())
        })
        .collect()
}

#[tokio::test]
async fn an_import_checks_a_rollup_condition_on_the_filled_row() {
    let db = books().await;
    let poor = MemoryVistaFactory::new(db.store().clone())
        .from_table(investors(&db))
        .unwrap()
        .with_condition("cash", FilterOp::Lt, int(60))
        .unwrap();
    let inserted = poor.import_values(&vista_rows(&[("v4", "New")])).await;
    assert_eq!(inserted.unwrap(), 1);
}

#[tokio::test]
async fn an_equality_on_a_rollup_column_is_not_written() {
    let db = books().await;
    let broke = MemoryVistaFactory::new(db.store().clone())
        .from_table(investors(&db))
        .unwrap()
        .with_condition("cash", FilterOp::Eq, int(0))
        .unwrap();
    let rows = vista_rows(&[("v5", "Newer")]);
    broke.insert_value("v5", &rows["v5"]).await.unwrap();
    let stored = db.store().table("investor").get("v5").unwrap();
    assert!(stored.get("cash").is_none(), "{stored:?}");
}

#[tokio::test]
async fn a_condition_on_a_rollup_column_filters() {
    let db = books().await;
    let mut poor = investors(&db);
    poor.add_condition(poor["cash"].lt(60));
    assert_eq!(ids(&poor).await, ["v2", "v3"]);
    let ds = poor.data_source();
    assert_eq!(ds.get_table_count(&poor).await.unwrap(), 2);
    let v1 = ds.get_table_value(&poor, &"v1".to_string()).await.unwrap();
    assert!(v1.is_none());

    let mut richest = investors(&db);
    richest.add_order(richest["cash"].descending());
    richest.set_pagination(Some(Pagination::window(0, 2)));
    assert_eq!(ids(&richest).await, ["v1", "v2"]);
}

/// `investors` whose `cash` is planned on each read that wants it; `plan`
/// counts those reads.
fn lazily_rolled(
    db: &MemoryDB,
    plan: impl Fn() -> vantage_core::Result<MemoryRollup> + Send + Sync + 'static,
) -> (Table<MemoryDB, EmptyEntity>, Arc<AtomicUsize>) {
    let planned = Arc::new(AtomicUsize::new(0));
    let calls = planned.clone();
    let table = Table::new("investor", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_lazy_memory_rollup("cash", move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            plan()
        });
    (table, planned)
}

/// A lazy roll-up is planned for a read that wants its column and for no
/// other: not when the table is built, counted, or read for the one column
/// a condition on a related table joins on.
#[tokio::test]
async fn a_lazy_rollup_is_planned_only_for_a_read_of_its_column() {
    let db = books().await;
    let (t, planned) = lazily_rolled(&db, || {
        Ok(over_ledger("cash", RollupOp::Sum, Some("amount")))
    });
    let ds = t.data_source();
    assert_eq!(ds.get_table_count(&t).await.unwrap(), 3);
    let mut moves = ledger(&db);
    moves.add_condition(db.related_in_condition("investor", &t, "id"));
    assert_eq!(ids(&moves).await, ["t1", "t2", "t3"]);
    assert_eq!(planned.load(Ordering::SeqCst), 0);

    assert_eq!(cell(&t, "v1", "cash").await, int(70));
    assert!(planned.load(Ordering::SeqCst) >= 1);
}

/// A plan that fails fails the read of its column and the check a factory
/// runs on a finished table, with the plan's own error.
#[tokio::test]
async fn a_lazy_rollup_that_cannot_be_planned_fails_the_read() {
    let db = books().await;
    let (t, _) = lazily_rolled(&db, || {
        Err(vantage_core::error!("roll-up column not found"))
    });
    let ds = t.data_source();
    for error in [
        ds.check_rollups(&t).unwrap_err(),
        ds.list_table_values(&t).await.unwrap_err(),
    ] {
        assert_eq!(error.message(), "roll-up column not found");
    }
    assert_eq!(ds.get_table_count(&t).await.unwrap(), 3);
}

fn decimal(text: &str) -> CborValue {
    CborValue::Tag(10, Box::new(CborValue::Text(text.into())))
}

/// Investors `v1` and `v2` and the ledger `moves`, written to the store.
fn raw_books(moves: Vec<(&str, &str, CborValue)>) -> MemoryDB {
    let db = MemoryDB::new();
    for id in ["v1", "v2"] {
        let row: Record<CborValue> = [
            ("id".to_string(), CborValue::Text(id.into())),
            ("name".to_string(), CborValue::Text(id.into())),
        ]
        .into_iter()
        .collect();
        db.store().table("investor").upsert(id, row);
    }
    let store = db.store().table("txn");
    for (id, investor, amount) in moves {
        let row: Record<CborValue> = [
            ("id".to_string(), CborValue::Text(id.into())),
            ("investor".to_string(), CborValue::Text(investor.into())),
            ("amount".to_string(), amount),
        ]
        .into_iter()
        .collect();
        store.upsert(id, row);
    }
    db
}

/// `v1` holds two decimals and an integer, `v2` a decimal and a float.
#[tokio::test]
async fn a_rollup_sums_decimal_children() {
    let db = raw_books(vec![
        ("d1", "v1", decimal("10.25")),
        ("d2", "v1", decimal("0.50")),
        ("d3", "v1", int(4)),
        ("d4", "v2", decimal("1.5")),
        ("d5", "v2", CborValue::Float(2.0)),
    ]);
    let t = investors(&db)
        .with_memory_rollup(over_ledger("low", RollupOp::Min, Some("amount")))
        .with_memory_rollup(over_ledger("high", RollupOp::Max, Some("amount")))
        .with_memory_rollup(over_ledger("mean", RollupOp::Avg, Some("amount")));
    let rows = t.data_source().list_table_values(&t).await.unwrap();
    let v1 = |c: &str| rows["v1"][c].value().clone();
    assert_eq!(v1("cash"), decimal("14.75"));
    assert_eq!(v1("low"), decimal("0.50"));
    assert_eq!(v1("high"), decimal("10.25"));
    let CborValue::Tag(10, mean) = v1("mean") else {
        panic!("not a decimal: {:?}", v1("mean"));
    };
    assert!(matches!(*mean, CborValue::Text(ref s) if s.starts_with("4.916")));
    let v2 = |c: &str| rows["v2"][c].value().clone();
    assert_eq!(v2("cash"), CborValue::Float(3.5));
    assert_eq!(v2("low"), decimal("1.5"));
    assert_eq!(v2("high"), CborValue::Float(2.0));
    assert_eq!(v2("mean"), CborValue::Float(1.75));
}

const UUID_TEXT: &str = "6f1c2b9a-0d3e-4f5a-8b7c-9d0e1f2a3b4c";

fn uuid_bytes() -> CborValue {
    let hex: String = UUID_TEXT.chars().filter(|c| *c != '-').collect();
    let bytes = (0..16)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    CborValue::Tag(37, Box::new(CborValue::Bytes(bytes)))
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn raw_row(cells: &[(&str, CborValue)]) -> Record<CborValue> {
    cells
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

/// Document `d1` in `en` and `de`, each draft and published (`p1`–`p4`),
/// `p5` without a locale, `p6` of document 7 held as an integer and `p7` of
/// a document held as a binary uuid. Plans: one on the `en` draft, two on the
/// published `en`, three on the `de` draft, one without a locale, one of
/// document "7" and two of the uuid document, as text and as tagged text.
fn versions() -> MemoryDB {
    let db = MemoryDB::new();
    let products = db.store().table("product");
    for (id, document, locale, draft) in [
        ("p1", text("d1"), text("en"), true),
        ("p2", text("d1"), text("en"), false),
        ("p3", text("d1"), text("de"), true),
        ("p4", text("d1"), text("de"), false),
        ("p5", text("d1"), CborValue::Null, false),
        ("p6", int(7), text("en"), false),
        ("p7", uuid_bytes(), text("en"), false),
    ] {
        products.upsert(
            id,
            raw_row(&[
                ("document_id", document),
                ("locale", locale),
                ("is_draft", CborValue::Bool(draft)),
            ]),
        );
    }
    let plans = db.store().table("plan");
    let tagged = CborValue::Tag(9, Box::new(text(UUID_TEXT)));
    for (id, document, locale, draft, price) in [
        ("a1", text("d1"), text("en"), true, 10),
        ("a2", text("d1"), text("en"), false, 20),
        ("a3", text("d1"), text("en"), false, 30),
        ("a4", text("d1"), text("de"), true, 1),
        ("a5", text("d1"), text("de"), true, 2),
        ("a6", text("d1"), text("de"), true, 3),
        ("a7", text("d1"), CborValue::Null, false, 100),
        ("a8", text("7"), text("en"), false, 7),
        ("a9", text(UUID_TEXT), text("en"), false, 40),
        ("a10", tagged.clone(), text("en"), false, 50),
    ] {
        plans.upsert(
            id,
            raw_row(&[
                ("product_document_id", document),
                ("locale", locale),
                ("is_draft", CborValue::Bool(draft)),
                ("price", int(price)),
            ]),
        );
    }
    db
}

fn over_plans(column: &str, op: RollupOp) -> MemoryRollup {
    MemoryRollup::new(column, "plan", "", op)
        .with_key("product_document_id", "document_id")
        .with_key("locale", "locale")
        .with_key("is_draft", "is_draft")
}

fn products(db: &MemoryDB) -> Table<MemoryDB, EmptyEntity> {
    Table::new("product", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("locale")
        .with_memory_rollup(over_plans("plans", RollupOp::Count))
        .with_memory_rollup(over_plans("total", RollupOp::Sum).with_source("price"))
}

fn plans(db: &MemoryDB) -> Table<MemoryDB, EmptyEntity> {
    Table::new("plan", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("product_document_id")
        .with_column_of::<String>("locale")
        .with_column_of::<bool>("is_draft")
        .with_column_of::<i64>("price")
}

/// Each product's plans, read as a list, as `[(count, sum)]` by id.
async fn per_product(db: &MemoryDB) -> Vec<(String, CborValue, CborValue)> {
    let t = products(db);
    let rows = t.data_source().list_table_values(&t).await.unwrap();
    rows.into_iter()
        .map(|(id, row)| {
            (
                id,
                row["plans"].value().clone(),
                row["total"].value().clone(),
            )
        })
        .collect()
}

/// A roll-up joined by several keys counts and sums each version's own
/// rows. A NULL key matches nothing; an integer key matches its text form,
/// and a binary uuid matches its text, plain or tagged.
#[tokio::test]
async fn a_rollup_over_several_keys_matches_every_key() {
    let db = versions();
    let expected = [
        ("p1", 1, 10),
        ("p2", 2, 50),
        ("p3", 3, 6),
        ("p4", 0, 0),
        ("p5", 0, 0),
        ("p6", 1, 7),
        ("p7", 2, 90),
    ]
    .map(|(id, n, sum)| (id.to_string(), int(n), int(sum)));
    assert_eq!(per_product(&db).await, expected);
    // One parent read on its own finds the same rows.
    let t = products(&db);
    assert_eq!(cell(&t, "p2", "total").await, int(50));
    assert_eq!(cell(&t, "p5", "plans").await, int(0));

    // The id and another key together: plans of no document, naming their
    // product by id, count only where the locale matches too.
    let plans = db.store().table("plan");
    for (id, product, locale) in [
        ("c1", "p2", text("en")),
        ("c2", "p2", text("de")),
        ("c3", "p3", text("de")),
        ("c4", "p5", CborValue::Null),
    ] {
        let row = raw_row(&[("product_id", text(product)), ("locale", locale)]);
        plans.upsert(id, row);
    }
    let by_id = MemoryRollup::new("mine", "plan", "product_id", RollupOp::Count)
        .with_key("locale", "locale");
    let t = products(&db).with_memory_rollup(by_id);
    let rows = t.data_source().list_table_values(&t).await.unwrap();
    let mine: Vec<CborValue> = rows.values().map(|r| r["mine"].value().clone()).collect();
    assert_eq!(mine, [0, 1, 1, 0, 0, 0, 0].map(int));
    // One parent: its id narrows the read, and the locale still applies.
    assert_eq!(cell(&t, "p2", "mine").await, int(1));
    assert_eq!(cell(&t, "p5", "mine").await, int(0));
}

/// A plan added in an open transaction counts inside it, and a plan whose
/// key changes counts for its new version on the next read.
#[tokio::test]
async fn a_rollup_over_several_keys_follows_writes() {
    let db = versions();
    let tx = Transaction::new();
    let joined = db.in_transaction(&tx).unwrap();
    let row: Record<AnyMemoryType> = [
        ("product_document_id", AnyMemoryType::from("d1")),
        ("locale", AnyMemoryType::from("de")),
        ("is_draft", AnyMemoryType::from(false)),
        ("price", AnyMemoryType::from(5_i64)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    joined
        .insert_table_value(&plans(&joined), &"b1".to_string(), &row)
        .await
        .unwrap();
    assert_eq!(cell(&products(&joined), "p4", "plans").await, int(1));
    assert_eq!(cell(&products(&db), "p4", "plans").await, int(0));
    tx.commit().await.unwrap();
    assert_eq!(cell(&products(&db), "p4", "plans").await, int(1));

    let moved: Record<AnyMemoryType> = [("locale".to_string(), AnyMemoryType::from("de"))]
        .into_iter()
        .collect();
    db.patch_table_value(&plans(&db), &"a1".to_string(), &moved)
        .await
        .unwrap();
    let t = products(&db);
    assert_eq!(cell(&t, "p1", "plans").await, int(0));
    assert_eq!(cell(&t, "p3", "plans").await, int(4));
}

/// `Decimal::MAX` plus a large integer overflows the decimal sum.
#[tokio::test]
async fn a_decimal_sum_past_the_decimal_range_is_a_float() {
    let max = "79228162514264337593543950335";
    let db = raw_books(vec![
        ("d1", "v1", decimal(max)),
        ("d2", "v1", CborValue::Integer(u64::MAX.into())),
    ]);
    let t = investors(&db);
    let CborValue::Float(cash) = cell(&t, "v1", "cash").await else {
        panic!("not a float");
    };
    assert!(cash > 7.9e28);
}
