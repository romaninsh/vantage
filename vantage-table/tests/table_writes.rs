#![cfg(feature = "mocks")]

//! The write pipeline of `Table`: set confinement, invariants, lifecycle hooks,
//! generated ids and audit timestamps. Expected outcomes come from the write
//! contract on `WritableValueSet` and the record-lifecycle chapter of the book.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use vantage_core::{Context, Priority, VantageError, error};
use vantage_dataset::prelude::*;
use vantage_table::prelude::*;
use vantage_table::table::{
    AfterCx, AfterFn, BeforeCx, BeforeDeleteFn, BeforeFn, DeleteAllCx, DeleteAllFn, DeleteCx,
    SelectCx, after_hook, before_delete_hook, before_hook, delete_all_hook, select_hook,
};
use vantage_table::write_context::{RequestContext, Transport, WriteContext};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{Capability, Transaction};

type MockTable = Table<MockTableSource, EmptyEntity>;
type Log = Arc<Mutex<Vec<String>>>;

fn rec(value: Value) -> Record<Value> {
    Record::from(value)
}

/// The columns this file's writes and hooks name; a write may name only
/// declared columns.
fn declared(table: MockTable) -> MockTable {
    [
        "name",
        "age",
        "parent",
        "parent_id",
        "price",
        "ssn",
        "created",
        "touched",
        "saved",
        "deleted",
        "inserted",
        "created_at",
        "updated_at",
    ]
    .into_iter()
    .fold(table, |table, column| {
        table.with_column_of::<String>(column)
    })
}

async fn empty() -> MockTable {
    let src = MockTableSource::new().with_data("t", vec![]).await;
    declared(MockTable::new("t", src))
}

async fn with_rows(rows: Vec<Value>) -> MockTable {
    let src = MockTableSource::new().with_data("t", rows).await;
    declared(MockTable::new("t", src).with_id_column("id"))
}

/// `all` holds `in1` (parent p1) and `out1` (parent p2); `set` is `all` narrowed
/// by `parent = "p1"`.
async fn sets() -> (MockTable, MockTable) {
    let all = with_rows(vec![
        json!({"id": "in1", "name": "a", "parent": "p1"}),
        json!({"id": "out1", "name": "b", "parent": "p2"}),
    ])
    .await;
    let condition = all
        .data_source()
        .eq_value_condition("parent", json!("p1"))
        .unwrap();
    let set = all.clone().with_condition(condition);
    (all, set)
}

fn recording_before(label: &'static str, log: Log) -> BeforeFn<MockTableSource> {
    before_hook(move |_cx: BeforeCx<'_, MockTableSource>| {
        let log = log.clone();
        Box::pin(async move {
            log.lock().unwrap().push(label.to_string());
            Ok(())
        })
    })
}

fn setting(column: &'static str, value: &'static str) -> BeforeFn<MockTableSource> {
    before_hook(move |cx: BeforeCx<'_, MockTableSource>| {
        cx.record.insert(column.to_string(), json!(value));
        Box::pin(async move { Ok(()) })
    })
}

fn failing_before() -> BeforeFn<MockTableSource> {
    before_hook(|_cx: BeforeCx<'_, MockTableSource>| {
        Box::pin(async move { Err(vantage_core::error!("rejected by hook")) })
    })
}

fn recording_after(label: &'static str, log: Log) -> AfterFn<MockTableSource> {
    after_hook(move |cx: AfterCx<'_, MockTableSource>| {
        let log = log.clone();
        let entry = format!("{label}:{}", cx.id);
        Box::pin(async move {
            log.lock().unwrap().push(entry);
            Ok(())
        })
    })
}

fn failing_after() -> AfterFn<MockTableSource> {
    after_hook(|_cx: AfterCx<'_, MockTableSource>| {
        Box::pin(async move { Err(vantage_core::error!("after-hook failed")) })
    })
}

fn veto() -> BeforeDeleteFn<MockTableSource> {
    before_delete_hook(|_cx: DeleteCx<'_, MockTableSource>| {
        Box::pin(async move { Err(vantage_core::error!("deletion not allowed")) })
    })
}

fn soft_delete() -> BeforeDeleteFn<MockTableSource> {
    before_delete_hook(|cx: DeleteCx<'_, MockTableSource>| {
        Box::pin(async move {
            let mut patch = Record::new();
            patch.insert("deleted".to_string(), json!("2026-01-01"));
            cx.table.patch_value(cx.id.clone(), &patch).await?;
            Ok(HookReturn::Handled)
        })
    })
}

fn seeing_former(seen: Arc<Mutex<Vec<Value>>>) -> BeforeDeleteFn<MockTableSource> {
    before_delete_hook(move |cx: DeleteCx<'_, MockTableSource>| {
        let seen = seen.clone();
        let former = cx.record["name"].clone();
        Box::pin(async move {
            seen.lock().unwrap().push(former);
            Ok(HookReturn::Proceed)
        })
    })
}

fn counting_after(calls: Arc<AtomicUsize>) -> AfterFn<MockTableSource> {
    after_hook(move |_cx: AfterCx<'_, MockTableSource>| {
        let calls = calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    })
}

// --- the set: confined writes -------------------------------------------------

#[tokio::test]
async fn delete_in_the_set_removes_the_row_and_a_retry_succeeds() {
    let (all, set) = sets().await;
    set.delete("in1").await.unwrap();
    assert!(all.get_value("in1").await.unwrap().is_none());
    set.delete("in1").await.unwrap();
}

#[tokio::test]
async fn delete_outside_the_set_reports_ok_and_leaves_the_row() {
    let (all, set) = sets().await;
    set.delete("out1").await.unwrap();
    assert!(all.get_value("out1").await.unwrap().is_some());
}

#[tokio::test]
async fn delete_of_a_missing_row_reports_ok() {
    let (_, set) = sets().await;
    set.delete("ghost").await.unwrap();
}

#[tokio::test]
async fn patch_that_nulls_the_sets_column_is_a_conflict() {
    let (_, set) = sets().await;
    let err = set
        .patch_value("in1", &rec(json!({"parent": null})))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
}

#[tokio::test]
async fn patch_hidden_row_refused_before_hooks() {
    let (all, set) = sets().await;
    let log: Log = Arc::default();
    let set = set.with_hook(Hook::BeforeUpdate(
        Phase::Validate,
        recording_before("before-update", log.clone()),
    ));
    let err = set
        .patch_value("out1", &rec(json!({"name": "x"})))
        .await
        .unwrap_err();
    assert!(err.is_not_found(), "{err}");
    assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
    let out1 = all.get_value("out1").await.unwrap().unwrap();
    assert_eq!(out1["name"], json!("b"));
}

/// The `outside_set` context of the first error in `err`'s source chain
/// that carries one, unquoted.
fn outside_set(err: &VantageError) -> Option<String> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        if let Some(value) = e
            .downcast_ref::<VantageError>()
            .and_then(|v| v.context.get("outside_set"))
        {
            return Some(value.trim_matches('"').to_string());
        }
        current = e.source();
    }
    None
}

#[tokio::test]
async fn outside_set_errors_carry_the_marker() {
    let (_, set) = sets().await;
    let hooked = set.clone().with_hook(Hook::BeforeUpdate(
        Phase::Validate,
        recording_before("before-update", Log::default()),
    ));
    let hidden = hooked
        .patch_value("out1", &rec(json!({"name": "x"})))
        .await
        .unwrap_err();
    assert_eq!(outside_set(&hidden).as_deref(), Some("t"), "{hidden}");

    let (all, _) = sets().await;
    let all = all.with_hook(Hook::BeforeUpdate(
        Phase::Validate,
        recording_before("before-update", Log::default()),
    ));
    let missing = all
        .patch_value("ghost", &rec(json!({"name": "x"})))
        .await
        .unwrap_err();
    assert!(missing.is_not_found(), "{missing}");
    assert_eq!(outside_set(&missing), None, "a bad id is no refusal");

    let moved = set
        .patch_value("in1", &rec(json!({"parent": "p2"})))
        .await
        .unwrap_err();
    assert_eq!(outside_set(&moved).as_deref(), Some("t"), "{moved}");

    let inserted = set
        .insert_return_id_value(&rec(json!({"name": "n", "parent": "p2"})))
        .await
        .unwrap_err();
    assert_eq!(outside_set(&inserted).as_deref(), Some("t"), "{inserted}");

    let replaced = set
        .replace_value("in1", &rec(json!({"name": "r", "parent": "p2"})))
        .await
        .unwrap_err();
    assert_eq!(outside_set(&replaced).as_deref(), Some("t"), "{replaced}");

    let wrapped = Err::<(), _>(hidden).context(error!("outer")).unwrap_err();
    assert_eq!(outside_set(&wrapped).as_deref(), Some("t"), "{wrapped}");
}

#[tokio::test]
async fn patch_naming_the_sets_own_value_is_accepted() {
    let (_, set) = sets().await;
    let patched = set
        .patch_value("in1", &rec(json!({"parent": "p1", "name": "q"})))
        .await
        .unwrap();
    assert_eq!(patched["name"], json!("q"));
}

#[tokio::test]
async fn replace_in_the_set_overwrites_or_creates_the_row_and_fills_the_sets_column() {
    let (all, set) = sets().await;
    set.replace_value("in1", &rec(json!({"name": "r"})))
        .await
        .unwrap();
    set.replace_value("new3", &rec(json!({"name": "s"})))
        .await
        .unwrap();
    let replaced = all.get_value("in1").await.unwrap().unwrap();
    assert_eq!(replaced["name"], json!("r"));
    assert_eq!(replaced["parent"], json!("p1"));
    let created = all.get_value("new3").await.unwrap().unwrap();
    assert_eq!(created["name"], json!("s"));
    assert_eq!(created["parent"], json!("p1"));
}

#[tokio::test]
async fn replace_drops_attributes_the_new_record_lacks() {
    let all = with_rows(vec![json!({"id": "1", "name": "a", "age": 3})]).await;
    all.replace_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    let row = all.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["name"], json!("b"));
    assert!(row.get("age").is_none());
}

#[tokio::test]
async fn replace_of_an_id_held_outside_the_set_is_a_conflict_and_leaves_the_row() {
    let (all, set) = sets().await;
    let err = set
        .replace_value("out1", &rec(json!({"name": "r"})))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
    assert_eq!(
        all.get_value("out1").await.unwrap().unwrap()["parent"],
        json!("p2")
    );
}

#[tokio::test]
async fn replace_that_would_leave_the_set_is_a_conflict() {
    let (_, set) = sets().await;
    let err = set
        .replace_value("in1", &rec(json!({"name": "r", "parent": "p2"})))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
}

#[tokio::test]
async fn an_unnarrowed_table_writes_anywhere() {
    let all = empty().await;
    all.delete("ghost").await.unwrap();
    all.insert_value("k1", &rec(json!({"name": "a"})))
        .await
        .unwrap();
    let again = all
        .insert_value("k1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    let Inserted::Existed(again) = again else {
        panic!("a repeated insert is Existed, got {again:?}");
    };
    assert_eq!(again["name"], json!("a"));
    all.replace_value("k2", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    assert!(all.get_value("k2").await.unwrap().is_some());
    let err = all
        .patch_value("ghost", &rec(json!({"name": "x"})))
        .await
        .unwrap_err();
    assert!(err.is_not_found(), "{err}");
}

#[tokio::test]
async fn conditioned_table_refuses_writes_the_source_cannot_confine() {
    let src = MockTableSource::new()
        .without_confined_writes()
        .with_data("t", vec![json!({"id": "1", "parent": "p1"})])
        .await;
    let all = declared(MockTable::new("t", src.clone()));
    let set = all
        .clone()
        .with_condition(src.eq_value_condition("parent", json!("p1")).unwrap());

    let r = rec(json!({"name": "x"}));
    assert!(
        set.insert_value("2", &r)
            .await
            .unwrap_err()
            .is_unsupported()
    );
    assert!(
        set.replace_value("1", &r)
            .await
            .unwrap_err()
            .is_unsupported()
    );
    assert!(set.patch_value("1", &r).await.unwrap_err().is_unsupported());
    assert!(set.delete("1").await.unwrap_err().is_unsupported());
    assert!(
        set.insert_return_id_value(&r)
            .await
            .unwrap_err()
            .is_unsupported()
    );
    all.delete("1").await.unwrap();
}

#[tokio::test]
async fn a_condition_the_source_cannot_evaluate_refuses_by_id_writes() {
    let all = with_rows(vec![json!({"id": "1", "price": 5})]).await;
    let set = all.with_condition(vantage_expressions::expr_any!("price > {}", 10));
    let r = rec(json!({"price": 20}));
    assert!(
        set.insert_value("2", &r)
            .await
            .unwrap_err()
            .is_unsupported()
    );
    assert!(set.patch_value("1", &r).await.unwrap_err().is_unsupported());
    assert!(set.delete("1").await.unwrap_err().is_unsupported());
}

// --- undeclared columns -------------------------------------------------------

/// A write names only declared columns: a column the table leaves out, a
/// case variant of a declared one, or one a hook sets is refused before the
/// source sees it. A table with no columns takes no values at all.
#[tokio::test]
async fn a_write_naming_an_undeclared_column_is_forbidden() {
    let src = MockTableSource::new()
        .with_data("t", vec![json!({"id": "1", "name": "a", "salary": 10})])
        .await;
    let table = MockTable::new("t", src.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<i64>("salary");

    for bad in [
        json!({"Salary": 99}),
        json!({"is_admin": 1}),
        json!({"name": "b", "is_admin": 1}),
    ] {
        let err = table.patch_value("1", &rec(bad.clone())).await.unwrap_err();
        assert!(err.is_forbidden(), "{bad}: {err}");
        let err = table
            .replace_value("1", &rec(bad.clone()))
            .await
            .unwrap_err();
        assert!(err.is_forbidden(), "{bad}: {err}");
        let err = table.insert_value("2", &rec(bad)).await.unwrap_err();
        assert!(err.is_forbidden(), "{err}");
    }
    let hooked = table.clone().with_hook(Hook::BeforeUpdate(
        Phase::Populate,
        setting("is_admin", "1"),
    ));
    let err = hooked
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap_err();
    assert!(err.is_forbidden(), "{err}");

    table
        .patch_value("1", &rec(json!({"salary": 11})))
        .await
        .unwrap();
    let stored = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(stored["salary"], json!(11));
    assert_eq!(stored["name"], json!("a"));
    assert!(stored.get("is_admin").is_none());

    let bare = MockTable::new("t", src).with_id_column("id");
    let err = bare
        .patch_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap_err();
    assert!(err.is_forbidden(), "{err}");
}

/// A contained host value a Populate hook sets goes through the contained
/// step like one the caller wrote: here the mock source, which can't decode
/// a host, refuses it rather than storing it unchecked.
#[tokio::test]
async fn a_host_value_a_hook_sets_goes_through_the_contained_table() {
    let src = MockTableSource::new()
        .with_data("t", vec![json!({"id": "1"})])
        .await;
    let table = MockTable::new("t", src)
        .with_id_column("id")
        .with_contained_one("address", "address", |db| {
            MockTable::new("address", db).with_column_of::<String>("city")
        })
        .with_hook(Hook::BeforeInsert(Phase::Populate, setting("address", "x")));

    let err = table.insert_value("2", &rec(json!({}))).await.unwrap_err();
    assert!(err.is_unsupported(), "{err}");
}

// --- denials ------------------------------------------------------------------

#[tokio::test]
async fn a_denied_table_write_is_forbidden() {
    let mut table = with_rows(vec![
        json!({"id": "1", "name": "a"}),
        json!({"id": "2", "name": "b"}),
    ])
    .await;
    table.deny(Capability::DeleteAll, "policy/crm.yaml#no-bulk-delete");
    let err = table.delete_all().await.unwrap_err();
    assert!(err.is_forbidden(), "{err}");
    assert_eq!(
        err.context.get("rule").map(String::as_str),
        Some("policy/crm.yaml#no-bulk-delete")
    );
    table.delete("1").await.unwrap();
    assert_eq!(table.list_values().await.unwrap().len(), 1);

    // A replace of a missing row would create it.
    table.deny(Capability::Insert, "policy/crm.yaml#no-new");
    let row = rec(json!({"id": "3", "name": "c"}));
    let err = table.replace_value("3", &row).await.unwrap_err();
    assert!(err.is_forbidden(), "{err}");
    assert!(table.get_value("3").await.unwrap().is_none());
    table
        .replace_value("2", &rec(json!({"id": "2", "name": "B"})))
        .await
        .unwrap();

    table.deny(Capability::Delete, "policy/crm.yaml#no-delete");
    assert!(table.delete("2").await.unwrap_err().is_forbidden());
}

#[test]
fn denials_reach_vista_metadata() {
    let mut table = MockTable::new("t", MockTableSource::new())
        .with_expression("label", |_| vantage_expressions::expr_any!("upper(name)"));
    table.deny_column("ssn", "r");
    let metadata = table.vista_metadata(Default::default());
    assert_eq!(metadata.denials.column_rule("ssn"), Some("r"));
    assert_eq!(
        metadata.denials.column_rule("label"),
        Some("expression column")
    );
}

// --- expression columns -------------------------------------------------------

#[tokio::test]
async fn replace_round_trip_drops_expression_column() {
    let mut table = with_rows(vec![json!({"id": "1", "name": "a", "ssn": "123"})])
        .await
        .with_expression("label", |_| vantage_expressions::expr_any!("upper(name)"));
    table.deny_column("ssn", "r");
    // The mock stores rows and evaluates no expressions; a SQL read would
    // return `label` with the row.
    let mut row = table.get_value("1").await.unwrap().unwrap();
    row.insert("label".to_string(), json!("A"));
    row.insert("name".to_string(), json!("b"));
    row.insert("ssn".to_string(), json!("x"));
    table.replace_value("1", &row).await.unwrap();
    let stored = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(stored["name"], json!("b"));
    assert!(stored.get("label").is_none());
    assert_eq!(stored["ssn"], json!("123"));
    let err = table
        .patch_value("1", &rec(json!({"label": "x"})))
        .await
        .unwrap_err();
    assert!(err.is_forbidden(), "{err}");
}

#[tokio::test]
async fn an_expression_column_a_hook_sets_never_reaches_the_patch() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_expression("label", |_| vantage_expressions::expr_any!("upper(name)"))
        .with_hook(Hook::BeforeUpdate(Phase::Populate, setting("label", "x")));
    table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    let stored = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(stored["name"], json!("b"));
    assert!(stored.get("label").is_none());
}

// --- invariants ---------------------------------------------------------------

async fn scoped() -> MockTable {
    empty().await.with_invariant("parent_id", json!("p1"))
}

#[tokio::test]
async fn insert_fills_an_absent_invariant_column() {
    let table = scoped().await;
    let id = table
        .insert_return_id_value(&rec(json!({"name": "absent"})))
        .await
        .unwrap();
    assert_eq!(
        table.get_value(id).await.unwrap().unwrap()["parent_id"],
        json!("p1")
    );
}

#[tokio::test]
async fn insert_with_a_conflicting_invariant_value_is_rejected() {
    let table = scoped().await;
    let err = table
        .insert_return_id_value(&rec(json!({"name": "wrong", "parent_id": "other"})))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
    assert!(table.list_values().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_later_invariant_for_the_same_column_overwrites_the_earlier_one() {
    let table = scoped().await.with_invariant("parent_id", json!("p9"));
    assert_eq!(table.invariants().get("parent_id"), Some(&json!("p9")));
    assert_eq!(table.invariants().len(), 1);
}

#[tokio::test]
async fn with_id_narrows_to_the_row_and_makes_inserts_conform_to_the_id() {
    let base = with_rows(vec![
        json!({"id": "1", "name": "a"}),
        json!({"id": "2", "name": "b"}),
    ])
    .await;
    let one = base.clone().with_id(json!("1")).unwrap();
    assert_eq!(one.invariants().get("id"), Some(&json!("1")));
    let rows = one.list_values().await.unwrap();
    assert_eq!(rows.keys().collect::<Vec<_>>(), ["1"]);

    let patched = one
        .patch_value("1", &rec(json!({"name": "b2"})))
        .await
        .unwrap();
    assert_eq!(patched["name"], json!("b2"));
}

#[tokio::test]
async fn with_id_without_an_id_field_is_an_error() {
    assert!(empty().await.with_id(json!("1")).is_err());
}

// --- lifecycle hooks ----------------------------------------------------------

#[tokio::test]
async fn before_insert_hook_mutates_the_record_before_it_is_written() {
    let table = empty().await.with_hook(Hook::BeforeInsert(
        Phase::Populate,
        setting("created", "yes"),
    ));
    let id = table
        .insert_return_id_value(&rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(
        table.get_value(id).await.unwrap().unwrap()["created"],
        json!("yes")
    );
}

#[tokio::test]
async fn before_insert_hook_runs_for_insert_value_too() {
    let table = empty().await.with_hook(Hook::BeforeInsert(
        Phase::Populate,
        setting("created", "yes"),
    ));
    let stored = table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert_eq!(stored["created"], json!("yes"));
}

#[tokio::test]
async fn before_insert_hook_does_not_run_on_replace_or_patch() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            setting("created", "yes"),
        ));
    table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    table
        .replace_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    assert!(
        table
            .get_value("1")
            .await
            .unwrap()
            .unwrap()
            .get("created")
            .is_none()
    );
}

#[tokio::test]
async fn before_update_hook_runs_on_replace_and_patch_but_not_insert() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeUpdate(
            Phase::Populate,
            setting("touched", "yes"),
        ));
    let patched = table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(patched["touched"], json!("yes"));
    let replaced = table
        .replace_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    assert_eq!(replaced["touched"], json!("yes"));
    let inserted = table
        .insert_value("2", &rec(json!({"name": "d"})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert!(inserted.get("touched").is_none());
}

#[tokio::test]
async fn before_save_hook_runs_on_insert_and_update() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeSave(Phase::Populate, setting("saved", "yes")));
    let inserted = table
        .insert_value("2", &rec(json!({"name": "d"})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert_eq!(inserted["saved"], json!("yes"));
    let patched = table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(patched["saved"], json!("yes"));
}

#[tokio::test]
async fn before_hooks_run_in_phase_order_then_registration_order() {
    let log: Log = Arc::default();
    let table = empty()
        .await
        .with_hook(Hook::BeforeInsert(
            Phase::Validate,
            recording_before("validate", log.clone()),
        ))
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            recording_before("populate-1", log.clone()),
        ))
        .with_hook(Hook::BeforeInsert(
            Phase::Normalize,
            recording_before("normalize", log.clone()),
        ))
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            recording_before("populate-2", log.clone()),
        ));
    table
        .insert_return_id_value(&rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        ["normalize", "populate-1", "populate-2", "validate"]
    );
}

#[test]
fn phases_order_normalize_then_populate_then_validate() {
    assert!(Phase::Normalize < Phase::Populate);
    assert!(Phase::Populate < Phase::Validate);
}

#[tokio::test]
async fn an_erroring_before_hook_cancels_the_write() {
    let table = empty()
        .await
        .with_hook(Hook::BeforeInsert(Phase::Populate, failing_before()));
    assert!(
        table
            .insert_value("1", &rec(json!({"name": "a"})))
            .await
            .is_err()
    );
    assert!(table.list_values().await.unwrap().is_empty());
}

#[tokio::test]
async fn before_hooks_run_ahead_of_invariant_enforcement() {
    let table = scoped().await.with_hook(Hook::BeforeInsert(
        Phase::Populate,
        setting("parent_id", "other"),
    ));
    let err = table
        .insert_return_id_value(&rec(json!({"name": "a"})))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
}

#[tokio::test]
async fn before_delete_hook_error_vetoes_the_delete() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeDelete(veto()));
    assert!(table.delete("1").await.is_err());
    assert!(table.get_value("1").await.unwrap().is_some());
}

#[tokio::test]
async fn before_delete_handled_skips_the_real_delete_and_reports_success() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeDelete(soft_delete()));
    table.delete("1").await.unwrap();
    let row = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["deleted"], json!("2026-01-01"));
}

#[tokio::test]
async fn before_delete_hook_sees_the_former_row() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeDelete(seeing_former(seen.clone())));
    table.delete("1").await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!("a")]);
    assert!(table.get_value("1").await.unwrap().is_none());
}

#[tokio::test]
async fn after_insert_after_update_and_after_delete_hooks_fire_with_the_id() {
    let log: Log = Arc::default();
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::AfterInsert(recording_after("ins", log.clone())))
        .with_hook(Hook::AfterUpdate(recording_after("upd", log.clone())))
        .with_hook(Hook::AfterDelete(recording_after("del", log.clone())));
    table
        .insert_value("2", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    table
        .patch_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    table
        .replace_value("1", &rec(json!({"name": "d"})))
        .await
        .unwrap();
    table.delete("2").await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["ins:2", "upd:1", "upd:1", "del:2"]);
}

#[tokio::test]
async fn after_save_hook_fires_on_insert_and_update() {
    let log: Log = Arc::default();
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::AfterSave(recording_after("save", log.clone())));
    table
        .insert_value("2", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    table
        .patch_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), ["save:2", "save:1"]);
}

fn counting_delete_all(calls: Arc<AtomicUsize>) -> DeleteAllFn<MockTableSource> {
    delete_all_hook(move |_cx: DeleteAllCx<'_, MockTableSource>| {
        let calls = calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    })
}

fn abc() -> Vec<Value> {
    vec![
        json!({"id": "1", "name": "a"}),
        json!({"id": "2", "name": "b"}),
        json!({"id": "3", "name": "c"}),
    ]
}

#[tokio::test]
async fn delete_all_without_a_before_delete_hook_runs_its_hooks_once_and_never_the_row_hooks() {
    let row_calls = Arc::new(AtomicUsize::new(0));
    let before_all = Arc::new(AtomicUsize::new(0));
    let after_all = Arc::new(AtomicUsize::new(0));
    let table = with_rows(abc())
        .await
        .with_hook(Hook::AfterDelete(counting_after(row_calls.clone())))
        .with_hook(Hook::BeforeDeleteAll(counting_delete_all(
            before_all.clone(),
        )))
        .with_hook(Hook::AfterDeleteAll(counting_delete_all(after_all.clone())));
    table.delete_all().await.unwrap();
    assert_eq!(row_calls.load(Ordering::SeqCst), 0);
    assert_eq!(before_all.load(Ordering::SeqCst), 1);
    assert_eq!(after_all.load(Ordering::SeqCst), 1);
    assert!(table.list_values().await.unwrap().is_empty());
}

/// A before-delete hook recording each row's name, refusing the row named
/// `refuse`.
fn refusing_row(
    refuse: &'static str,
    seen: Arc<Mutex<Vec<Value>>>,
) -> BeforeDeleteFn<MockTableSource> {
    before_delete_hook(move |cx: DeleteCx<'_, MockTableSource>| {
        let name = cx.record["name"].clone();
        let seen = seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(name.clone());
            if name == json!(refuse) {
                return Err(vantage_core::error!("row refused"));
            }
            Ok(HookReturn::Proceed)
        })
    })
}

#[tokio::test]
async fn delete_all_with_a_before_delete_hook_deletes_row_by_row() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let row_calls = Arc::new(AtomicUsize::new(0));
    let before_all = Arc::new(AtomicUsize::new(0));
    let table = with_rows(abc())
        .await
        .with_hook(Hook::BeforeDelete(refusing_row("none", seen.clone())))
        .with_hook(Hook::AfterDelete(counting_after(row_calls.clone())))
        .with_hook(Hook::BeforeDeleteAll(counting_delete_all(
            before_all.clone(),
        )));
    table.delete_all().await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!("a"), json!("b"), json!("c")]);
    assert_eq!(row_calls.load(Ordering::SeqCst), 3);
    assert_eq!(before_all.load(Ordering::SeqCst), 1);
    assert!(table.list_values().await.unwrap().is_empty());
}

#[tokio::test]
async fn delete_all_where_one_row_is_refused_deletes_nothing() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let table = with_rows(abc())
        .await
        .with_hook(Hook::BeforeDelete(refusing_row("c", seen.clone())));
    let err = table.delete_all().await.unwrap_err();
    assert_eq!(err.message(), "row refused");
    assert_eq!(table.list_values().await.unwrap().len(), 3);
}

#[tokio::test]
async fn delete_all_row_by_row_deletes_only_the_set() {
    let (all, set) = sets().await;
    let set = set.with_hook(Hook::BeforeDelete(refusing_row("none", Arc::default())));
    set.delete_all().await.unwrap();
    let left: Vec<String> = all.list_values().await.unwrap().into_keys().collect();
    assert_eq!(left, ["out1"]);
}

// --- the write path reads the stored row --------------------------------------

/// `plain` holds row 1 with `ssn` "123"; `masked` is the same table with an
/// after-load hook that reads `ssn` back as "***" and `ssn` read-only.
async fn masked_ssn() -> (MockTable, MockTable) {
    let plain = with_rows(vec![json!({"id": "1", "name": "a", "ssn": "123"})]).await;
    let mut masked = plain.clone().with_hook(Hook::AfterLoad(
        vantage_table::table::after_load_hook_sync::<MockTableSource>(|record, _| {
            record.insert("ssn".to_string(), json!("***"));
            Ok(())
        }),
    ));
    masked.deny_column("ssn", "masked");
    (plain, masked)
}

fn stored_ssn(seen: Arc<Mutex<Vec<Value>>>) -> BeforeFn<MockTableSource> {
    before_hook(move |cx: BeforeCx<'_, MockTableSource>| {
        seen.lock()
            .unwrap()
            .push(cx.stored.map_or(Value::Null, |s| s["ssn"].clone()));
        Box::pin(async { Ok(()) })
    })
}

#[tokio::test]
async fn a_replace_keeps_the_stored_value_of_a_column_after_load_masks() {
    let (plain, masked) = masked_ssn().await;
    masked
        .replace_value("1", &rec(json!({"name": "b", "ssn": "***"})))
        .await
        .unwrap();
    let row = plain.get_value("1").await.unwrap().unwrap();
    assert_eq!(
        (row["name"].clone(), row["ssn"].clone()),
        (json!("b"), json!("123"))
    );
}

#[tokio::test]
async fn update_and_delete_hooks_see_the_stored_row_not_the_loaded_one() {
    let (plain, masked) = masked_ssn().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let deleted_in = deleted.clone();
    let masked = masked
        .with_hook(Hook::BeforeUpdate(
            Phase::Populate,
            stored_ssn(seen.clone()),
        ))
        .with_hook(Hook::BeforeDelete(before_delete_hook(
            move |cx: DeleteCx<'_, MockTableSource>| {
                deleted_in.lock().unwrap().push(cx.record["ssn"].clone());
                Box::pin(async { Ok(HookReturn::Proceed) })
            },
        )));
    masked
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!("123")]);
    assert_eq!(
        plain.get_value("1").await.unwrap().unwrap()["ssn"],
        json!("123")
    );
    masked.delete("1").await.unwrap();
    assert_eq!(*deleted.lock().unwrap(), [json!("123")]);
}

// --- upsert -------------------------------------------------------------------

/// Logs `label` and whether the hook saw a stored row.
fn logging_stored(label: &'static str, log: Log) -> BeforeFn<MockTableSource> {
    before_hook(move |cx: BeforeCx<'_, MockTableSource>| {
        let entry = format!(
            "{label}:{}",
            cx.stored.map_or("-".to_string(), |s| s["name"].to_string())
        );
        log.lock().unwrap().push(entry);
        Box::pin(async { Ok(()) })
    })
}

fn insert_and_update_logged(table: MockTable, log: &Log) -> MockTable {
    table
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            logging_stored("ins", log.clone()),
        ))
        .with_hook(Hook::BeforeUpdate(
            Phase::Populate,
            logging_stored("upd", log.clone()),
        ))
        .with_hook(Hook::AfterInsert(recording_after("after-ins", log.clone())))
        .with_hook(Hook::AfterUpdate(recording_after("after-upd", log.clone())))
}

#[tokio::test]
async fn upsert_of_a_new_row_runs_the_insert_hooks() {
    let log: Log = Arc::default();
    let table = insert_and_update_logged(with_rows(vec![]).await, &log);
    let stored = table
        .upsert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(stored["name"], json!("a"));
    assert_eq!(*log.lock().unwrap(), ["ins:-", "after-ins:1"]);
    assert!(table.get_value("1").await.unwrap().is_some());
}

#[tokio::test]
async fn upsert_of_an_existing_row_runs_the_update_hooks_with_the_stored_row() {
    let log: Log = Arc::default();
    let table = insert_and_update_logged(
        with_rows(vec![json!({"id": "1", "name": "a", "age": 1})]).await,
        &log,
    );
    table
        .upsert_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), [r#"upd:"a""#, "after-upd:1"]);
    let row = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["name"], json!("b"));
    assert!(row.get("age").is_none(), "an upsert replaces the whole row");
}

#[tokio::test]
async fn before_delete_all_error_cancels() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_hook(Hook::BeforeDeleteAll(delete_all_hook(
            |_cx: DeleteAllCx<'_, MockTableSource>| {
                Box::pin(async move { Err(vantage_core::error!("not allowed")) })
            },
        )));
    assert!(table.delete_all().await.is_err());
    assert_eq!(table.list_values().await.unwrap().len(), 1);
}

#[tokio::test]
async fn delete_all_hook_sees_the_set_conditions() {
    let seen = Arc::new(Mutex::new(0usize));
    let (_all, set) = sets().await;
    let s = seen.clone();
    let set = set.with_hook(Hook::BeforeDeleteAll(delete_all_hook(
        move |cx: DeleteAllCx<'_, MockTableSource>| {
            *s.lock().unwrap() = cx.table.conditions().count();
            Box::pin(async move { Ok(()) })
        },
    )));
    set.delete_all().await.unwrap();
    assert_eq!(*seen.lock().unwrap(), 1);
}

#[tokio::test]
async fn delete_outside_the_set_runs_no_hooks_and_deletes_nothing() {
    let (all, set) = sets().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let set = set.with_hook(Hook::AfterDelete(counting_after(calls.clone())));

    set.delete("out1").await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(all.get_value("out1").await.unwrap().is_some());

    set.delete("in1").await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    set.delete("in1").await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a missing row runs no hooks"
    );
}

#[tokio::test]
async fn a_failing_after_hook_surfaces_an_error_but_the_write_stays_committed() {
    let table = empty().await.with_hook(Hook::AfterInsert(failing_after()));
    assert!(
        table
            .insert_value("1", &rec(json!({"name": "a"})))
            .await
            .is_err()
    );
    assert!(table.get_value("1").await.unwrap().is_some());
}

#[tokio::test]
async fn after_insert_hook_skips_an_existed_insert() {
    let calls = Arc::new(AtomicUsize::new(0));
    let table = empty()
        .await
        .with_hook(Hook::AfterInsert(counting_after(calls.clone())));
    for _ in 0..2 {
        table
            .insert_value("1", &rec(json!({"name": "a"})))
            .await
            .unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn prepare_insert_runs_hooks_and_invariants_without_writing() {
    let table = scoped().await.with_hook(Hook::BeforeInsert(
        Phase::Populate,
        setting("created", "yes"),
    ));
    let prepared = table
        .prepare_insert(&rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(prepared["created"], json!("yes"));
    assert_eq!(prepared["parent_id"], json!("p1"));
    assert!(table.list_values().await.unwrap().is_empty());
}

#[tokio::test]
async fn prepare_insert_refuses_a_table_whose_source_cannot_confine_writes() {
    let src = MockTableSource::new().without_confined_writes();
    let condition = src.eq_value_condition("parent", json!("p1")).unwrap();
    let set = declared(MockTable::new("t", src)).with_condition(condition);
    let err = set
        .prepare_insert(&rec(json!({"name": "a"})))
        .await
        .unwrap_err();
    assert!(err.is_unsupported(), "{err}");
}

#[tokio::test]
async fn finish_insert_runs_the_after_insert_hooks() {
    let log: Log = Arc::default();
    let table = empty()
        .await
        .with_hook(Hook::AfterInsert(recording_after("ins", log.clone())));
    table
        .finish_insert(&"7".to_string(), &rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), ["ins:7"]);
}

// --- typed writes -------------------------------------------------------------

/// A source that types `age` the way a driver types a declared integer
/// column: text that holds a number becomes the number, other text doesn't
/// fit. Every column it is asked about goes to `log`.
async fn typed(rows: Vec<Value>, log: Log) -> MockTable {
    let src = MockTableSource::new()
        .with_column_coercion(move |column, value| {
            log.lock().unwrap().push(column.to_string());
            match (column, value) {
                ("age", Value::String(text)) => {
                    text.parse::<i64>().map(Value::from).map_err(|_| {
                        vantage_core::error!("not an integer", column = column, value = text)
                            .mark_invalid_value()
                    })
                }
                (_, value) => Ok(value),
            }
        })
        .with_data("t", rows)
        .await;
    MockTable::new("t", src)
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<i64>("age")
}

fn seeing(column: &'static str, seen: Arc<Mutex<Vec<Value>>>) -> BeforeFn<MockTableSource> {
    before_hook(move |cx: BeforeCx<'_, MockTableSource>| {
        seen.lock().unwrap().push(cx.record[column].clone());
        Box::pin(async move { Ok(()) })
    })
}

#[tokio::test]
async fn insert_replace_and_patch_type_declared_columns_through_the_source() {
    let log: Log = Arc::default();
    let table = typed(vec![], log.clone()).await;
    table
        .insert_value("1", &rec(json!({"name": "a", "age": "41"})))
        .await
        .unwrap();
    assert_eq!(
        table.get_value("1").await.unwrap().unwrap()["age"],
        json!(41)
    );
    table
        .replace_value("1", &rec(json!({"id": "1", "name": "a", "age": "42"})))
        .await
        .unwrap();
    assert_eq!(
        table.get_value("1").await.unwrap().unwrap()["age"],
        json!(42)
    );
    table
        .patch_value("1", &rec(json!({"age": "43"})))
        .await
        .unwrap();
    let row = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["age"], json!(43));
    assert_eq!(row["name"], json!("a"));
    // The id column never reaches the source.
    let mut seen = log.lock().unwrap().clone();
    seen.sort();
    assert_eq!(seen, ["age", "age", "age", "name", "name"]);
}

#[tokio::test]
async fn values_are_typed_after_populate_hooks_and_before_validate_hooks() {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let table = typed(vec![], Log::default())
        .await
        .with_hook(Hook::BeforeSave(
            Phase::Validate,
            seeing("age", seen.clone()),
        ))
        .with_hook(Hook::BeforeSave(Phase::Populate, setting("age", "5")));
    table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap();
    table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!(5), json!(5)]);
    assert_eq!(
        table.get_value("1").await.unwrap().unwrap()["age"],
        json!(5)
    );
}

#[tokio::test]
async fn invariants_compare_typed_values() {
    let table = typed(vec![], Log::default())
        .await
        .with_invariant("age", json!(5));
    table
        .insert_value("1", &rec(json!({"name": "a", "age": "5"})))
        .await
        .unwrap();
    table
        .patch_value("1", &rec(json!({"age": "5"})))
        .await
        .unwrap();
    table
        .replace_value("1", &rec(json!({"name": "b", "age": "5"})))
        .await
        .unwrap();
}

#[tokio::test]
async fn untyped_invariants_are_typed_before_they_compare_or_stamp() {
    let table = typed(vec![], Log::default())
        .await
        .with_invariant("age", json!("5"));
    table
        .insert_value("1", &rec(json!({"name": "a", "age": "5"})))
        .await
        .unwrap();
    table
        .patch_value("1", &rec(json!({"age": 5})))
        .await
        .unwrap();
    table
        .replace_value("1", &rec(json!({"name": "b", "age": "5"})))
        .await
        .unwrap();
    table
        .insert_value("2", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    assert_eq!(
        table.get_value("2").await.unwrap().unwrap()["age"],
        json!(5)
    );
}

#[tokio::test]
async fn a_value_that_does_not_fit_is_invalid_value_and_writes_nothing() {
    let log: Log = Arc::default();
    let table = typed(
        vec![json!({"id": "1", "name": "a", "age": 1})],
        Log::default(),
    )
    .await
    .with_hook(Hook::BeforeSave(
        Phase::Validate,
        recording_before("validate", log.clone()),
    ));
    let bad = rec(json!({"name": "b", "age": "old"}));
    let err = table.insert_value("2", &bad).await.unwrap_err();
    assert!(err.is_invalid_value(), "{err}");
    let err = table.replace_value("1", &bad).await.unwrap_err();
    assert!(err.is_invalid_value(), "{err}");
    let err = table.patch_value("1", &bad).await.unwrap_err();
    assert!(err.is_invalid_value(), "{err}");
    assert!(log.lock().unwrap().is_empty(), "no Validate hook ran");
    let rows = table.list_values().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows["1"]["age"], json!(1));
    assert_eq!(rows["1"]["name"], json!("a"));
}

#[tokio::test]
async fn a_row_read_and_written_back_unchanged_stays_unchanged() {
    let table = typed(
        vec![json!({"id": "1", "name": "a", "age": 41})],
        Log::default(),
    )
    .await;
    vantage_dataset::contract::check_round_trip(&table, "1".to_string()).await;
}

// --- generated ids ------------------------------------------------------------

#[test]
fn uuid_generators_make_fresh_hyphenated_uuids_of_their_version() {
    let v7 = IdGenerator::UuidV7;
    let (a, b) = (v7.generate(), v7.generate());
    assert_ne!(a, b);
    assert_eq!(a.len(), 36);
    assert_eq!(a.as_bytes()[14], b'7');

    let v4 = IdGenerator::UuidV4;
    let c = v4.generate();
    assert_eq!(c.len(), 36);
    assert_eq!(c.as_bytes()[14], b'4');
}

#[test]
fn uuid_v7_ids_sort_by_creation_time() {
    let ids: Vec<String> = (0..3)
        .map(|_| {
            let id = IdGenerator::UuidV7.generate();
            std::thread::sleep(std::time::Duration::from_millis(2));
            id
        })
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);
}

#[test]
fn custom_generator_calls_the_closure() {
    assert_eq!(
        IdGenerator::custom(|| "made-up".into()).generate(),
        "made-up"
    );
}

#[tokio::test]
async fn a_generated_id_fills_an_absent_or_null_id_and_keeps_a_supplied_one() {
    let table = empty()
        .await
        .with_generated_id(IdGenerator::custom(|| "made-up".into()));
    let absent = table
        .insert_return_id_value(&rec(json!({"name": "a"})))
        .await
        .unwrap();
    let supplied = table
        .insert_return_id_value(&rec(json!({"id": "fixed-1", "name": "b"})))
        .await
        .unwrap();
    assert_eq!(absent, "made-up");
    assert_eq!(supplied, "fixed-1");
    assert_eq!(
        table.get_value("made-up").await.unwrap().unwrap()["name"],
        json!("a")
    );

    let mut other = empty().await;
    other.add_generated_id(IdGenerator::custom(|| "made-up".into()));
    let null = other
        .insert_return_id_value(&rec(json!({"id": null, "name": "c"})))
        .await
        .unwrap();
    assert_eq!(null, "made-up");
}

#[tokio::test]
async fn a_failing_generator_fails_the_insert() {
    let table = empty().await.with_generated_id(IdGenerator::fallible(|| {
        Err(vantage_core::error!("no ids today"))
    }));
    let err = table
        .insert_return_id_value(&rec(json!({"name": "a"})))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no ids today"), "{err}");
}

#[tokio::test]
async fn generated_ids_never_touch_patch_or_replace() {
    let table = with_rows(vec![json!({"id": "1", "name": "a"})])
        .await
        .with_generated_id(IdGenerator::custom(|| "made-up".into()));
    table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    table
        .replace_value("1", &rec(json!({"name": "c"})))
        .await
        .unwrap();
    let row = table.get_value("1").await.unwrap().unwrap();
    assert_eq!(row["name"], json!("c"));
    assert!(table.get_value("made-up").await.unwrap().is_none());
}

// --- audit timestamps ---------------------------------------------------------

fn is_rfc3339_utc_seconds(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 20
            && s.ends_with('Z')
            && s.as_bytes()[4] == b'-'
            && s.as_bytes()[10] == b'T'
            && s.as_bytes()[13] == b':'
    })
}

#[tokio::test]
async fn with_timestamps_stamps_created_and_updated_on_insert() {
    let table = empty().await.with_timestamps();
    let id = table
        .insert_return_id_value(&rec(json!({"id": "1", "name": "a"})))
        .await
        .unwrap();
    let row = table.get_value(id).await.unwrap().unwrap();
    assert!(is_rfc3339_utc_seconds(&row["created_at"]), "{row:?}");
    assert!(is_rfc3339_utc_seconds(&row["updated_at"]), "{row:?}");
}

#[tokio::test]
async fn with_timestamps_keeps_a_caller_supplied_created_at() {
    let table = empty().await.with_timestamps();
    let stored = table
        .insert_value(
            "1",
            &rec(json!({"name": "a", "created_at": "2000-01-01T00:00:00Z"})),
        )
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert_eq!(stored["created_at"], json!("2000-01-01T00:00:00Z"));
    assert!(is_rfc3339_utc_seconds(&stored["updated_at"]));
}

#[tokio::test]
async fn with_timestamps_stamps_a_null_created_at() {
    let table = empty().await.with_timestamps();
    let stored = table
        .insert_value("1", &rec(json!({"name": "a", "created_at": null})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert!(is_rfc3339_utc_seconds(&stored["created_at"]));
}

#[tokio::test]
async fn with_timestamps_updates_only_updated_at_on_patch() {
    let table = with_rows(vec![
        json!({"id": "1", "name": "a", "created_at": "2000-01-01T00:00:00Z"}),
    ])
    .await
    .with_timestamps();
    let patched = table
        .patch_value("1", &rec(json!({"name": "b"})))
        .await
        .unwrap();
    assert_eq!(patched["created_at"], json!("2000-01-01T00:00:00Z"));
    assert!(is_rfc3339_utc_seconds(&patched["updated_at"]));
    assert_eq!(patched["name"], json!("b"));
}

#[tokio::test]
async fn with_timestamps_rewrites_updated_at_on_every_write() {
    let table = with_rows(vec![
        json!({"id": "1", "name": "a", "updated_at": "2000-01-01T00:00:00Z"}),
    ])
    .await
    .with_timestamps();
    let replaced = table
        .replace_value(
            "1",
            &rec(json!({"name": "b", "updated_at": "2000-01-01T00:00:00Z"})),
        )
        .await
        .unwrap();
    assert_ne!(replaced["updated_at"], json!("2000-01-01T00:00:00Z"));
}

#[tokio::test]
async fn with_audit_stamps_the_named_columns() {
    let table = empty()
        .await
        .with_audit(Timestamps::new().created("inserted").updated("touched"));
    let stored = table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert!(is_rfc3339_utc_seconds(&stored["inserted"]));
    assert!(is_rfc3339_utc_seconds(&stored["touched"]));
    assert!(stored.get("created_at").is_none());
    assert!(stored.get("updated_at").is_none());
}

#[tokio::test]
async fn timestamps_default_to_created_at_and_updated_at() {
    let table = empty().await.with_audit(Timestamps::default());
    let stored = table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert!(stored.contains_key("created_at"));
    assert!(stored.contains_key("updated_at"));
}

// ---- before values on update ----

type Seen = Arc<Mutex<Vec<(Option<Value>, Value)>>>;

/// Records `(before[column], record[column])` for each after-update.
fn before_and_after(column: &'static str, seen: Seen) -> AfterFn<MockTableSource> {
    after_hook(move |cx: AfterCx<'_, MockTableSource>| {
        let pair = (
            cx.before.map(|b| b[column].clone()),
            cx.record[column].clone(),
        );
        let seen = seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(pair);
            Ok(())
        })
    })
}

#[tokio::test]
async fn after_update_sees_former_and_written_row_on_replace() {
    let seen: Seen = Arc::default();
    let table = with_rows(vec![json!({"id": "1", "name": "a", "age": 1})])
        .await
        .with_hook(Hook::AfterUpdate(before_and_after("name", seen.clone())));
    table
        .replace_value("1", &rec(json!({"name": "b", "age": 1})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![(Some(json!("a")), json!("b"))]);
}

#[tokio::test]
async fn after_update_sees_former_and_written_row_on_patch() {
    let seen: Seen = Arc::default();
    let table = with_rows(vec![json!({"id": "1", "name": "a", "age": 1})])
        .await
        .with_hook(Hook::AfterUpdate(before_and_after("age", seen.clone())));
    table
        .patch_value("1", &rec(json!({"age": 2})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![(Some(json!(1)), json!(2))]);
}

fn counting_reads(calls: Arc<AtomicUsize>) -> Hook<MockTableSource> {
    Hook::BeforeSelect(select_hook(move |_cx: SelectCx<'_, MockTableSource>| {
        calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }))
}

/// A `BeforeSelect` counts the table's reads: an update reads the former
/// row only for an after-update hook.
#[tokio::test]
async fn update_reads_former_only_when_update_hooks_exist() {
    let row = || vec![json!({"id": "1", "name": "a", "age": 1})];
    let update = |table: MockTable| async move {
        table
            .replace_value("1", &rec(json!({"name": "b", "age": 1})))
            .await
            .unwrap();
        table
            .patch_value("1", &rec(json!({"age": 2})))
            .await
            .unwrap();
    };

    let reads = Arc::new(AtomicUsize::new(0));
    update(
        with_rows(row())
            .await
            .with_hook(counting_reads(reads.clone())),
    )
    .await;
    assert_eq!(reads.load(Ordering::SeqCst), 0, "no update hooks, no read");

    let reads = Arc::new(AtomicUsize::new(0));
    let seen: Seen = Arc::default();
    let hooked = with_rows(row())
        .await
        .with_hook(counting_reads(reads.clone()))
        .with_hook(Hook::AfterUpdate(before_and_after("age", seen)));
    update(hooked).await;
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "one former-row read per update"
    );
}

#[tokio::test]
async fn after_save_on_insert_has_no_before() {
    let seen: Seen = Arc::default();
    let table = empty()
        .await
        .with_hook(Hook::AfterSave(before_and_after("name", seen.clone())));
    table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![(None, json!("a"))]);
}

#[tokio::test]
async fn patch_of_a_row_outside_the_set_runs_no_after_hook() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (all, set) = sets().await;
    let set = set.with_hook(Hook::AfterUpdate(counting_after(calls.clone())));
    let _ = set.patch_value("out1", &rec(json!({"name": "x"}))).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        all.get_value("out1").await.unwrap().unwrap()["name"],
        json!("b"),
        "the row outside the set is untouched"
    );
}

// ---- write context ----

fn principal(name: &str) -> ciborium::Value {
    ciborium::Value::Map(vec![(
        ciborium::Value::Text("name".into()),
        ciborium::Value::Text(name.into()),
    )])
}

fn group_seen_before(seen: Arc<Mutex<Vec<Option<String>>>>) -> BeforeFn<MockTableSource> {
    before_hook(move |cx: BeforeCx<'_, MockTableSource>| {
        let group = cx.context.and_then(|c| c.group.clone());
        let seen = seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(group);
            Ok(())
        })
    })
}

fn group_seen_after(seen: Arc<Mutex<Vec<Option<String>>>>) -> AfterFn<MockTableSource> {
    after_hook(move |cx: AfterCx<'_, MockTableSource>| {
        let group = cx.context.and_then(|c| c.group.clone());
        let seen = seen.clone();
        Box::pin(async move {
            seen.lock().unwrap().push(group);
            Ok(())
        })
    })
}

#[tokio::test]
async fn write_context_reaches_before_and_after_hooks() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let table = empty()
        .await
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            group_seen_before(seen.clone()),
        ))
        .with_hook(Hook::AfterInsert(group_seen_after(seen.clone())));
    let context = WriteContext::new()
        .with_principal(principal("ana"))
        .with_group("g1");
    context
        .scope(async { table.insert_value("1", &rec(json!({"name": "a"}))).await })
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Some("g1".to_string()), Some("g1".to_string())]
    );
}

#[tokio::test]
async fn no_context_outside_a_scope() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let table = empty()
        .await
        .with_hook(Hook::BeforeInsert(
            Phase::Populate,
            group_seen_before(seen.clone()),
        ))
        .with_hook(Hook::AfterInsert(group_seen_after(seen.clone())));
    table
        .insert_value("1", &rec(json!({"name": "a"})))
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![None, None]);
}

#[tokio::test]
async fn write_context_current_is_none_outside_a_scope() {
    assert!(WriteContext::current().is_none());
    let inside = WriteContext::new()
        .with_principal(principal("ana"))
        .scope(async { WriteContext::current() })
        .await;
    assert_eq!(inside.unwrap().principal, Some(principal("ana")));
}

#[tokio::test]
async fn write_context_carries_the_request() {
    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    WriteContext::new()
        .with_request(
            RequestContext::new(Transport::Ws)
                .with_ip(ip)
                .with_header("User-Agent", "x")
                .with_header("Referer", "https://a.test/?token=tok-9")
                .with_cookie("_ga", "GA1.1.123"),
        )
        .scope(async {
            let request = WriteContext::current().unwrap().request.unwrap();
            assert_eq!(request.transport.as_str(), "ws");
            assert_eq!(request.ip, Some(ip));
            assert_eq!(request.header("user-agent"), Some("x"));
            assert_eq!(request.cookie("_ga"), Some("GA1.1.123"));
            assert_eq!(request.cookie("missing"), None);

            let debug = format!("{request:?}");
            assert!(debug.contains("referer=***"), "{debug}");
            assert!(
                !debug.contains("tok-9") && !debug.contains("GA1.1.123"),
                "{debug}"
            );
        })
        .await;
}

#[test]
fn a_request_stores_its_address_canonically_and_carries_a_country() {
    let mapped: IpAddr = "::ffff:203.0.113.7".parse().unwrap();
    let request = RequestContext::new(Transport::Rest).with_ip(mapped);
    assert_eq!(request.ip, Some("203.0.113.7".parse().unwrap()));
    assert_eq!(request.country(), None);

    let request = request.with_country("GB");
    assert_eq!(request.country(), Some("GB"));
    assert_eq!(
        RequestContext::new(Transport::Rest)
            .with_country(" gb ")
            .country(),
        Some("GB")
    );
    assert_eq!(
        RequestContext::new(Transport::Rest)
            .with_country("")
            .country(),
        None
    );

    let v6: IpAddr = "2001:db8::1".parse().unwrap();
    assert_eq!(RequestContext::new(Transport::Ws).with_ip(v6).ip, Some(v6));
}

#[test]
fn a_request_carries_the_header_names_its_api_lets_scripts_read() {
    let request = RequestContext::new(Transport::Rest);
    assert!(request.client_headers().is_empty());

    let request = request.with_client_headers([" X-Region ", "x-tier", ""]);
    assert_eq!(request.client_headers(), ["x-region", "x-tier"]);
}

// ---- unavailable sources ----
// The clock is paused, so the back-off between attempts takes no real time.

async fn source_with(faults: impl FnOnce(MockTableSource) -> MockTableSource) -> MockTable {
    let src = MockTableSource::new().with_data("t", vec![]).await;
    declared(MockTable::new("t", faults(src)))
}

#[tokio::test(start_paused = true)]
async fn essential_write_retries_unavailable_until_it_lands() {
    let table = source_with(|src| src.with_unavailable_writes(2)).await;
    let inserted = Priority::Essential
        .scope(table.insert_value("k1", &rec(json!({"name": "a"}))))
        .await
        .unwrap();
    assert!(matches!(inserted, Inserted::Created(_)), "{inserted:?}");
    assert_eq!(table.data_source().write_attempts(), 3);
    assert!(table.get_value("k1").await.unwrap().is_some());
}

#[tokio::test(start_paused = true)]
async fn background_write_makes_one_attempt() {
    let table = source_with(|src| src.with_unavailable_writes(2)).await;
    let err = table
        .insert_value("k1", &rec(json!({"name": "a"})))
        .await
        .unwrap_err();
    assert!(err.is_unavailable(), "{err}");
    assert_eq!(table.data_source().write_attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn conflict_is_never_retried() {
    let (_, set) = sets().await;
    let err = Priority::Essential
        .scope(set.insert_value("out1", &rec(json!({"name": "x"}))))
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
    assert_eq!(set.data_source().write_attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn essential_retry_after_an_ambiguous_failure_reports_created() {
    let calls = Arc::new(AtomicUsize::new(0));
    let table = source_with(|src| src.with_lost_write_replies(1))
        .await
        .with_hook(Hook::AfterInsert(counting_after(calls.clone())));
    let inserted = Priority::Essential
        .scope(table.insert_value("k1", &rec(json!({"name": "a"}))))
        .await
        .unwrap();
    assert!(matches!(inserted, Inserted::Created(_)), "{inserted:?}");
    assert_eq!(table.data_source().write_attempts(), 2);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "after-insert hooks run once"
    );
}

#[tokio::test(start_paused = true)]
async fn no_single_op_retry_inside_a_transaction() {
    let tx = Transaction::new();
    let table =
        source_with(|src| src.with_unavailable_writes(1).with_transaction(tx.clone())).await;
    let err = Priority::Essential
        .scope(table.insert_value("k1", &rec(json!({"name": "a"}))))
        .await
        .unwrap_err();
    assert!(err.is_unavailable(), "{err}");
    assert_eq!(table.data_source().write_attempts(), 1);
}

/// The first delete lands but its reply is lost; during the back-off another
/// writer puts a new row under the id. The retry judges that row with the
/// before-delete hooks before deleting it.
#[tokio::test(start_paused = true)]
async fn a_retried_delete_judges_the_row_it_finds() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let src = MockTableSource::new()
        .with_data("t", vec![json!({"id": "1", "name": "old"})])
        .await
        .with_lost_write_replies(1);
    let table = declared(MockTable::new("t", src).with_id_column("id"))
        .with_hook(Hook::BeforeDelete(seeing_former(seen.clone())));
    let writer = declared(MockTable::new("t", table.data_source().clone()).with_id_column("id"));
    let other = tokio::spawn(async move {
        while writer.data_source().write_attempts() == 0 {
            tokio::task::yield_now().await;
        }
        writer
            .insert_value("1", &rec(json!({"name": "new"})))
            .await
            .unwrap();
    });
    Priority::Essential.scope(table.delete("1")).await.unwrap();
    other.await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!("old"), json!("new")]);
    assert!(table.get_value("1").await.unwrap().is_none());
}
