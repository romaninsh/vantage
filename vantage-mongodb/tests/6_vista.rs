//! Vista integration: typed `Table<MongoDB, _>` → `Vista` and YAML → `Vista`.
//!
//! Requires a running MongoDB. Set `MONGODB_URL` (defaults to
//! `mongodb://localhost:27017`). Each test runs against a fresh randomised
//! database and drops it on the way out.

#![cfg(feature = "vista")]

use std::error::Error;

use bson::oid::ObjectId;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_dataset::prelude::*;
use vantage_mongodb::vista::{MongoBlock, MongoColumnBlock, MongoVistaSpec};
use vantage_mongodb::{AnyMongoType, MongoDB, MongoId};
use vantage_table::table::{Hook, Phase, Table, before_hook_sync};
use vantage_types::temporal::duration;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{Capability, FilterOp, SortDirection, Vista, VistaFactory};

/// Tests share `Box<dyn Error>` so `?` accepts both `mongodb::error::Error`
/// (raw driver setup) and `vantage_core::Error` (vista calls) uniformly.
type TestResult = std::result::Result<(), Box<dyn Error>>;

fn mongo_url() -> String {
    std::env::var("MONGODB_URL").unwrap_or_else(|_| "mongodb://localhost:27017".into())
}

async fn setup() -> (MongoDB, String) {
    let db_name = format!("vantage_vista_{}", ObjectId::new().to_hex());
    let db = MongoDB::connect(&mongo_url(), &db_name)
        .await
        .expect("connect mongo");
    (db, db_name)
}

async fn teardown(db: &MongoDB, db_name: &str) {
    db.database()
        .drop()
        .await
        .unwrap_or_else(|e| eprintln!("drop {db_name}: {e}"));
}

fn product_table(db: MongoDB) -> Table<MongoDB, EmptyEntity> {
    Table::<MongoDB, EmptyEntity>::new("product", db)
        .with_column_of::<String>("name")
        .with_column_of::<i64>("price")
        .with_column_of::<bool>("is_deleted")
}

fn rec(fields: &[(&str, AnyMongoType)]) -> Record<AnyMongoType> {
    fields
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

#[tokio::test]
async fn vista_lists_typed_mongo_as_cbor() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    let id = MongoId::from(ObjectId::new());
    table
        .insert_value(
            id.clone(),
            &rec(&[
                ("name", AnyMongoType::new("Cupcake".to_string())),
                ("price", AnyMongoType::new(250i64)),
                ("is_deleted", AnyMongoType::new(false)),
            ]),
        )
        .await?;

    let vista = db.vista_factory().from_table(table)?;

    assert_eq!(vista.name(), "product");
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 1);

    let key = id.to_string();
    let row = rows.get(&key).expect("row keyed by hex id");
    assert_eq!(
        row.get("name"),
        Some(&CborValue::Text("Cupcake".to_string()))
    );
    assert_eq!(row.get("price"), Some(&CborValue::Integer(250i64.into())));
    assert_eq!(row.get("is_deleted"), Some(&CborValue::Bool(false)));

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_get_value_by_id() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    let id = MongoId::from(ObjectId::new());
    table
        .insert_value(
            id.clone(),
            &rec(&[("name", AnyMongoType::new("Tart".to_string()))]),
        )
        .await?;

    let vista = db.vista_factory().from_table(table)?;

    let row = vista.get_value(id.to_string()).await?.expect("found");
    assert_eq!(row.get("name"), Some(&CborValue::Text("Tart".to_string())));

    let missing = vista.get_value("nonexistenthex000000000000").await?;
    assert!(missing.is_none());

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_count_with_eq_condition() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    for (n, deleted) in [("A", false), ("B", true), ("C", false)] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[
                    ("name", AnyMongoType::new(n.to_string())),
                    ("is_deleted", AnyMongoType::new(deleted)),
                ]),
            )
            .await?;
    }

    let mut vista = db.vista_factory().from_table(table)?;
    assert_eq!(vista.count().await?, 3);

    vista.add_condition("is_deleted", FilterOp::Eq, CborValue::Bool(false))?;
    assert_eq!(vista.count().await?, 2);

    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 2);

    teardown(&db, &name).await;
    Ok(())
}

/// The shell's count reads the source directly, so it must check the hook
/// itself; list, get, windows and cursors go through the table.
#[tokio::test]
async fn before_select_refuses_vista_list_get_count_and_window() -> TestResult {
    use vantage_table::table::{Hook, SelectCx, select_hook};

    let (db, name) = setup().await;
    let table = product_table(db.clone()).with_hook(Hook::BeforeSelect(select_hook(
        |_cx: SelectCx<'_, MongoDB>| Box::pin(async { Err(vantage_core::error!("read refused")) }),
    )));
    let vista = db.vista_factory().from_table(table)?;

    let refused = |e: vantage_core::VantageError| e.to_string().contains("read refused");
    assert!(vista.list_values().await.is_err_and(refused));
    let id = MongoId::from(ObjectId::new()).to_string();
    assert!(vista.get_value(id).await.is_err_and(refused));
    assert!(vista.count().await.is_err_and(refused));
    assert!(vista.fetch_window(0, 2).await.is_err_and(refused));
    assert!(vista.fetch_cursor(None, 2).await.is_err_and(refused));

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_yaml_loads_collection_and_columns() -> TestResult {
    let (db, name) = setup().await;

    db.collection::<bson::Document>("clients")
        .insert_one(bson::doc! {
            "name": "Marty",
            "is_paying_client": true,
        })
        .await?;

    let yaml = r#"
name: client
columns:
  _id:
    type: object_id
    flags: [id]
  name:
    type: string
    flags: [title, searchable]
  is_paying_client:
    type: bool
mongo:
  collection: clients
"#;

    let vista = db.vista_factory().from_yaml(yaml)?;

    assert_eq!(vista.name(), "client");
    assert_eq!(vista.id_column(), Some("_id"));
    assert_eq!(vista.title_columns(), vec!["name"]);

    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 1);
    let (_, row) = rows.into_iter().next().unwrap();
    assert_eq!(row.get("name"), Some(&CborValue::Text("Marty".to_string())));
    assert_eq!(row.get("is_paying_client"), Some(&CborValue::Bool(true)));

    // What if the load gives a script host: a `lazy:` column compiles on it.
    #[cfg(feature = "rhai")]
    {
        let host = vantage_rhai::Host::builder(vantage_rhai::Limits::background())
            .vocab_fn(|engine| {
                engine.register_fn("twice", |s: &str| format!("{s}{s}"));
            })
            .build();
        let cx = vantage_vista::BuildContext::default().with_script_host(std::sync::Arc::new(host));
        let lazy = yaml.replace(
            "mongo:\n",
            "  shout: { type: string, lazy: 'twice(row.name)' }\nmongo:\n",
        );
        let spec = serde_yaml_ng::from_str(&lazy)?;
        let rows = db
            .vista_factory()
            .build_from_spec_in(spec, &cx)?
            .list_values()
            .await?;
        let (_, row) = rows.into_iter().next().unwrap();
        assert_eq!(
            row.get("shout"),
            Some(&CborValue::Text("MartyMarty".into()))
        );
    }

    // MongoDB generates only `_id`: an auto id stored anywhere else would be
    // missing from every inserted row, so the build refuses it.
    let auto = |column: &str| format!("name: client\ncolumns:\n  id: {column}\n");
    let err = db
        .vista_factory()
        .from_yaml(&auto("{ type: object_id, flags: [id, auto] }"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("auto id column must be stored at `_id`"),
        "{err}"
    );
    db.vista_factory().from_yaml(&auto(
        "{ type: object_id, flags: [id, auto], mongo: { field: _id } }",
    ))?;

    teardown(&db, &name).await;
    Ok(())
}

#[test]
fn yaml_spec_parses_the_collection_columns_types_and_flags() {
    let yaml = r#"
name: client
columns:
  _id:
    type: object_id
    flags: [id]
  name:
    type: string
    flags: [title, searchable]
  is_paying_client:
    type: bool
mongo:
  collection: clients
"#;
    let spec: MongoVistaSpec = serde_yaml_ng::from_str(yaml).unwrap();
    assert_eq!(spec.name, "client");
    assert_eq!(spec.columns.len(), 3);
    assert_eq!(
        spec.driver
            .mongo
            .as_ref()
            .and_then(|m| m.collection.as_deref()),
        Some("clients")
    );
    assert_eq!(spec.columns["_id"].col_type.as_deref(), Some("object_id"));
    assert!(spec.columns["name"].has_flag(vantage_vista::ColumnFlag::Title));
}

/// A vista of `runs` on a server that isn't there: whatever gets as far as a
/// query fails with an error of its own.
async fn offline_runs(columns: &str) -> vantage_core::Result<Vista> {
    let client =
        mongodb::Client::with_uri_str("mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=50")
            .await
            .unwrap();
    MongoDB::new(client, "offline")
        .vista_factory()
        .with_change_streams(true)
        .from_yaml(&format!(
            "name: runs\ncolumns:\n  _id: {{ flags: [id] }}\n{columns}"
        ))
}

#[tokio::test]
async fn a_duration_column_is_refused_for_want_of_a_store_type() {
    let err = offline_runs("  took: { type: duration }\n")
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("MongoDB has no duration type"), "{err}");
    assert!(err.contains("took"), "{err}");
}

#[tokio::test]
async fn a_duration_value_is_refused_by_every_write_and_condition() {
    let columns = "  took: {}\n  size: { type: int }\n  at: { type: time }\n  extra: { type: json }\n  more: {}\n";
    let runs = offline_runs(columns).await.unwrap();
    let refused = |column: &str, err: vantage_core::VantageError| {
        let err = err.to_string();
        assert!(err.contains("MongoDB has no duration type"), "{err}");
        assert!(err.contains(&format!("`{column}`")), "{column}: {err}");
    };

    let length = duration(&TimeDelta::minutes(165));
    let list = CborValue::Array(vec![1.into(), length.clone()]);
    let map = CborValue::Map(vec![("steps".into(), list.clone())]);
    let unreadable = CborValue::Tag(1002, Box::new("x".into()));
    for (column, value) in [
        ("took", &length),
        ("took", &unreadable),
        ("size", &length),
        ("at", &length),
        ("extra", &map),
        ("more", &list),
        ("more", &map),
    ] {
        let row: Record<CborValue> = [(column.to_string(), value.clone())].into_iter().collect();
        refused(column, runs.insert_value("r1", &row).await.unwrap_err());
        refused(column, runs.insert_return_id_value(&row).await.unwrap_err());
        refused(column, runs.replace_value("r1", &row).await.unwrap_err());
        refused(column, runs.upsert_value("r1", &row).await.unwrap_err());
        refused(column, runs.patch_value("r1", &row).await.unwrap_err());
        let rows = [("r1".to_string(), row)].into_iter().collect();
        refused(column, runs.import_values(&rows).await.unwrap_err());
    }

    let narrowed = |op, value| runs.clone().with_condition("took", op, value);
    refused("took", narrowed(FilterOp::Gt, length).unwrap_err());
    refused("took", narrowed(FilterOp::InSet, list).unwrap_err());
    refused("took", narrowed(FilterOp::Eq, unreadable).unwrap_err());

    // Text, numbers, other tags and a user's own `$duration` key are the
    // store's to hold.
    let own = |value: CborValue| CborValue::Map(vec![("$duration".into(), value)]);
    let instant = CborValue::Tag(0, Box::new("2026-01-02T03:04:05Z".into()));
    for value in [
        "2h45m".into(),
        CborValue::from(9900),
        instant,
        own("whatever".into()),
        own("120m".into()),
        own(5.into()),
    ] {
        narrowed(FilterOp::Eq, value.clone()).unwrap();
        let row: Record<CborValue> = [("took".to_string(), value)].into_iter().collect();
        let err = runs.insert_value("r1", &row).await.unwrap_err().to_string();
        assert!(!err.contains("duration"), "{err}");
    }
}

/// A hook runs after the row is converted, so what it sets is checked by the
/// write itself.
#[tokio::test]
async fn a_duration_a_hook_sets_is_refused() -> TestResult {
    let length = duration(&TimeDelta::minutes(165));
    let map = CborValue::Map(vec![(
        "steps".into(),
        CborValue::Array(vec![length.clone()]),
    )]);
    let unreadable = CborValue::Tag(1002, Box::new("x".into()));
    for value in [length, map, unreadable] {
        let hook = before_hook_sync::<MongoDB>(move |record, _| {
            record.insert("took".to_string(), AnyMongoType::from(value.clone()));
            Ok(())
        });
        let (db, name) = setup().await;
        let stored = bson::doc! { "_id": "r1", "name": "x" };
        let coll = db.doc_collection("runs");
        coll.insert_one(&stored).await?;
        let table = Table::<MongoDB, EmptyEntity>::new("runs", db.clone())
            .with_column_of::<String>("name")
            .with_column_of::<String>("took")
            .with_hook(Hook::BeforeInsert(Phase::Populate, hook.clone()))
            .with_hook(Hook::BeforeUpdate(Phase::Populate, hook));
        let runs = db.vista_factory().from_table(table)?;
        let row: Record<CborValue> = [("name".to_string(), "y".into())].into_iter().collect();
        let rows = [("r2".to_string(), row.clone())].into_iter().collect();
        for err in [
            runs.insert_value("r2", &row).await.unwrap_err(),
            runs.insert_return_id_value(&row).await.unwrap_err(),
            runs.replace_value("r1", &row).await.unwrap_err(),
            runs.patch_value("r1", &row).await.unwrap_err(),
            runs.import_values(&rows).await.unwrap_err(),
        ] {
            let err = err.to_string();
            assert!(
                err.contains(
                    "`took`: MongoDB has no duration type; declare the column `int` and store \
                     its whole seconds"
                ),
                "{err}"
            );
        }
        assert_eq!(coll.find_one(bson::doc! {}).await?, Some(stored));
        assert_eq!(coll.count_documents(bson::doc! {}).await?, 1);
        teardown(&db, &name).await;
    }
    Ok(())
}

#[test]
fn yaml_mongo_blocks_reject_unknown_fields_naming_the_key() {
    let table = "name: c\ncolumns:\n  _id: { flags: [id] }\nmongo:\n  collection: c\n  bogus: 1\n";
    let err = serde_yaml_ng::from_str::<MongoVistaSpec>(table).unwrap_err();
    assert!(err.to_string().contains("bogus"), "{err}");

    let column = "name: c\ncolumns:\n  _id: { flags: [id], mongo: { bogus: 1 } }\n";
    let err = serde_yaml_ng::from_str::<MongoVistaSpec>(column).unwrap_err();
    assert!(err.to_string().contains("bogus"), "{err}");

    let reference = "name: c\ncolumns:\n  _id: { flags: [id] }\nreferences:\n  o:\n    table: o\n    kind: has_many\n    foreign_key: c_id\n    mongo: { bogus: 1 }\n";
    let err = serde_yaml_ng::from_str::<MongoVistaSpec>(reference).unwrap_err();
    assert!(err.to_string().contains("bogus"), "{err}");
}

#[test]
fn the_view_flag_parses_defaults_off_and_is_left_out_when_off() {
    let yaml = "name: report\ncolumns:\n  _id: { flags: [id] }\nmongo:\n  collection: sales_report\n  view: true\n";
    let spec: MongoVistaSpec = serde_yaml_ng::from_str(yaml).unwrap();
    assert!(spec.driver.mongo.as_ref().unwrap().view);
    assert!(!MongoBlock::default().view);

    let off = serde_yaml_ng::to_string(&MongoBlock::default()).unwrap();
    assert!(!off.contains("view"), "{off}");
    let on = MongoBlock {
        view: true,
        ..MongoBlock::default()
    };
    assert!(
        serde_yaml_ng::to_string(&on)
            .unwrap()
            .contains("view: true")
    );
}

#[test]
fn yaml_without_a_mongo_block_has_none_and_scripts_and_reference_blocks_parse() {
    let bare: MongoVistaSpec = serde_yaml_ng::from_str(
        "name: clients\ncolumns:\n  _id: { type: object_id, flags: [id] }\n",
    )
    .unwrap();
    assert!(bare.driver.mongo.is_none());

    let yaml = r#"
name: client
columns:
  _id: { type: object_id, flags: [id] }
mongo:
  rhai: '[#{"$match": #{}}]'
  modify: 'self.with_condition(#{a: 1})'
references:
  orders:
    table: order
    kind: has_many
    foreign_key: client_id
    mongo:
      rhai: 'table("order").where("client_id", row._id)'
"#;
    let spec: MongoVistaSpec = serde_yaml_ng::from_str(yaml).unwrap();
    let block = spec.driver.mongo.as_ref().unwrap();
    assert!(block.rhai.as_deref().unwrap().contains("$match"));
    assert!(block.modify.as_deref().unwrap().contains("with_condition"));
    assert!(block.args.is_empty());
    let reference = spec.references["orders"].driver.mongo.as_ref().unwrap();
    assert!(reference.rhai.as_deref().unwrap().starts_with("table("));
}

#[tokio::test]
async fn a_spec_without_a_mongo_block_reads_the_collection_named_like_the_spec() -> TestResult {
    let (db, name) = setup().await;
    db.doc_collection("clients")
        .insert_one(bson::doc! { "_id": "c1", "name": "Marty" })
        .await?;

    let vista = db.vista_factory().from_yaml(
        "name: clients\ncolumns:\n  _id: { type: string, flags: [id] }\n  name: { type: string }\n",
    )?;
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows["c1"].get("name"),
        Some(&CborValue::Text("Marty".into()))
    );

    teardown(&db, &name).await;
    Ok(())
}

#[test]
fn a_column_path_is_the_nested_path_split_on_dots_the_field_or_nothing() {
    let nested = MongoColumnBlock {
        field: None,
        nested_path: Some("address.city".into()),
    };
    assert_eq!(
        nested.resolved_path("city").unwrap(),
        Some(vec!["address".to_string(), "city".to_string()])
    );

    let renamed = MongoColumnBlock {
        field: Some("fullName".into()),
        nested_path: None,
    };
    assert_eq!(
        renamed.resolved_path("full_name").unwrap(),
        Some(vec!["fullName".to_string()])
    );

    assert_eq!(
        MongoColumnBlock::default()
            .resolved_path("anything")
            .unwrap(),
        None
    );
}

#[test]
fn a_nested_path_wins_over_a_field_when_both_are_set() {
    let both = MongoColumnBlock {
        field: Some("fullName".into()),
        nested_path: Some("name.full".into()),
    };
    assert_eq!(
        both.resolved_path("full_name").unwrap(),
        Some(vec!["name".to_string(), "full".to_string()])
    );
}

#[test]
fn an_empty_nested_path_or_empty_segment_is_refused_naming_the_column() {
    for bad in ["", "a..b", ".a", "a.", "."] {
        let block = MongoColumnBlock {
            field: None,
            nested_path: Some(bad.to_string()),
        };
        let err = block
            .resolved_path("city")
            .expect_err("a nested path with an empty segment must be refused");
        let msg = err.to_string();
        assert!(
            msg.contains("nested_path") && msg.contains("city"),
            "`{bad}`: {msg}"
        );
    }
}

#[test]
fn an_empty_field_is_refused_naming_the_column() {
    let block = MongoColumnBlock {
        field: Some(String::new()),
        nested_path: None,
    };
    let msg = block.resolved_path("name").unwrap_err().to_string();
    assert!(msg.contains("field") && msg.contains("name"), "{msg}");
}

#[tokio::test]
async fn vista_writes_round_trip_via_cbor() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());
    let vista = db.vista_factory().from_table(table)?;

    let id = ObjectId::new().to_hex();
    let record: Record<CborValue> = vec![
        ("name".to_string(), CborValue::Text("Pie".into())),
        ("price".to_string(), CborValue::Integer(99i64.into())),
        ("is_deleted".to_string(), CborValue::Bool(false)),
    ]
    .into_iter()
    .collect();

    vista.insert_value(id.clone(), &record).await?;

    let fetched = vista.get_value(id.clone()).await?.expect("inserted");
    assert_eq!(fetched.get("name"), Some(&CborValue::Text("Pie".into())));
    assert_eq!(
        fetched.get("price"),
        Some(&CborValue::Integer(99i64.into()))
    );

    vista.delete(id.clone()).await?;
    assert!(vista.get_value(id.clone()).await?.is_none());

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_capabilities_advertise_read_write() -> TestResult {
    let (db, name) = setup().await;
    let table = Table::<MongoDB, EmptyEntity>::new("anything", db.clone());
    let vista = db.vista_factory().from_table(table)?;

    let caps = vista.capabilities();
    for capability in [
        Capability::Insert,
        Capability::Update,
        Capability::Delete,
        Capability::ConfineWrites,
        Capability::Order,
        Capability::Search,
        Capability::FilterOps,
        Capability::NativeConditions,
        Capability::Window,
        Capability::Cursor,
        Capability::Traverse,
    ] {
        assert!(caps.has(capability), "{capability}");
    }
    let live = db.supports_change_streams();
    assert_eq!(caps.has(Capability::Subscribe), live);
    assert_eq!(caps.has(Capability::Import), live);

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_insert_without_id_reads_back_the_stored_row() -> TestResult {
    let (db, name) = setup().await;
    let mut vista = db.vista_factory().from_table(product_table(db.clone()))?;
    let record: Record<CborValue> = [("name".to_string(), CborValue::Text("Scone".into()))]
        .into_iter()
        .collect();
    let id = vista.insert_return_id_value(&record).await?;
    assert_eq!(id.len(), 24, "a generated ObjectId in hex: {id}");
    let stored = vista.get_value(id.clone()).await?.expect("stored");
    assert_eq!(stored.get("name"), Some(&CborValue::Text("Scone".into())));

    // The quicksearch is part of the set: a row that misses it is refused
    // before it is stored.
    vista.set_search(Some("nothing like it"))?;
    let err = vista.insert_return_id_value(&record).await.unwrap_err();
    assert!(err.is_conflict(), "{err:?}");
    assert_eq!(vista.count().await?, 0);

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_upsert_creates_then_replaces() -> TestResult {
    let (db, name) = setup().await;
    let vista = db.vista_factory().from_table(product_table(db.clone()))?;
    let id = ObjectId::new().to_hex();
    let named = |n: &str| -> Record<CborValue> {
        [("name".to_string(), CborValue::Text(n.into()))]
            .into_iter()
            .collect()
    };

    let created = vista.upsert_value(&id, &named("Bun")).await?;
    assert_eq!(created.get("name"), Some(&CborValue::Text("Bun".into())));
    let replaced = vista.upsert_value(&id, &named("Roll")).await?;
    assert_eq!(replaced.get("name"), Some(&CborValue::Text("Roll".into())));
    assert_eq!(vista.count().await?, 1);

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_clone_owns_its_narrowing() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());
    for n in ["A", "B"] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[("name", AnyMongoType::new(n.to_string()))]),
            )
            .await?;
    }
    let vista = db.vista_factory().from_table(table)?;
    let narrowed =
        vista
            .clone()
            .with_condition("name", FilterOp::Eq, CborValue::Text("A".into()))?;
    assert_eq!(narrowed.count().await?, 1);
    assert_eq!(vista.count().await?, 2);
    assert!(narrowed.is_narrowed() && !vista.is_narrowed());

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_nested_path_reads_writes_and_filters() -> TestResult {
    let (db, name) = setup().await;

    // Seed two raw docs with nested address sub-doc and an aliased fullName.
    db.collection::<bson::Document>("clients")
        .insert_many(vec![
            bson::doc! {
                "fullName": "Marty McFly",
                "address": { "city": "Hill Valley", "zip": "1985", "street": "Lyon Drive" },
            },
            bson::doc! {
                "fullName": "Doc Brown",
                "address": { "city": "Hill Valley", "zip": "1955" },
            },
        ])
        .await?;

    let yaml = r#"
name: client
columns:
  _id:
    type: object_id
    flags: [id]
  full_name:
    type: string
    flags: [title]
    mongo:
      field: fullName
  city:
    type: string
    mongo:
      nested_path: address.city
  zip:
    type: string
    mongo:
      nested_path: address.zip
mongo:
  collection: clients
"#;

    let mut vista = db.vista_factory().from_yaml(yaml)?;

    // Read: nested_path values are surfaced under the spec column name.
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 2);
    let marty = rows
        .values()
        .find(|r| r.get("full_name") == Some(&CborValue::Text("Marty McFly".into())))
        .expect("marty present");
    assert_eq!(
        marty.get("city"),
        Some(&CborValue::Text("Hill Valley".into()))
    );
    assert_eq!(marty.get("zip"), Some(&CborValue::Text("1985".into())));
    // Raw BSON keys must not leak through alongside the spec names.
    assert!(marty.get("address").is_none());
    assert!(marty.get("fullName").is_none());

    // Filter: nested_path translates to dot-notation server-side.
    vista.add_condition("zip", FilterOp::Eq, CborValue::Text("1985".into()))?;
    assert_eq!(vista.count().await?, 1);
    let only = vista.list_values().await?;
    assert_eq!(only.len(), 1);
    let marty_id = only.keys().next().expect("marty").clone();

    // Write: a new vista without the filter, insert via spec names.
    let vista = db.vista_factory().from_yaml(yaml)?;

    // Patch: one nested_path column sets its dotted path; the declared and
    // undeclared siblings in the sub-document stay.
    let patch: Record<CborValue> = vec![("zip".to_string(), CborValue::Text("1986".into()))]
        .into_iter()
        .collect();
    vista.patch_value(marty_id.clone(), &patch).await?;
    let raw = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": ObjectId::parse_str(&marty_id)? })
        .await?
        .expect("patched doc present");
    assert_eq!(
        raw.get_document("address")?,
        &bson::doc! { "city": "Hill Valley", "zip": "1986", "street": "Lyon Drive" }
    );

    // The sub-document goes through the `contains_one` its columns make: a
    // dotted key takes only declared fields, and the host only a document.
    // The host written whole is a free-form map (see `null_removes_key`).
    for undeclared in [("address.street", CborValue::Text("Elm Street".into()))] {
        let patch: Record<CborValue> = vec![(undeclared.0.to_string(), undeclared.1)]
            .into_iter()
            .collect();
        let err = vista
            .patch_value(marty_id.clone(), &patch)
            .await
            .unwrap_err();
        assert!(err.is_forbidden(), "{err}");
    }
    let scalar: Record<CborValue> = vec![("address".to_string(), CborValue::Text("gone".into()))]
        .into_iter()
        .collect();
    let err = vista
        .patch_value(marty_id.clone(), &scalar)
        .await
        .unwrap_err();
    assert!(err.is_invalid_value(), "{err}");
    let raw = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": ObjectId::parse_str(&marty_id)? })
        .await?
        .expect("doc present");
    assert_eq!(
        raw.get_document("address")?.get_str("street")?,
        "Lyon Drive"
    );
    assert!(raw.get_document("address")?.get("secret").is_none());

    // A null parent: the patch writes the sub-document whole, built from the
    // leaves it sets.
    let lorraine = ObjectId::new();
    db.collection::<bson::Document>("clients")
        .insert_one(bson::doc! { "_id": lorraine, "fullName": "Lorraine", "address": null })
        .await?;
    let patch: Record<CborValue> = vec![
        ("city".to_string(), CborValue::Text("Hill Valley".into())),
        ("zip".to_string(), CborValue::Text("1955".into())),
    ]
    .into_iter()
    .collect();
    vista.patch_value(lorraine.to_hex(), &patch).await?;
    let raw = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": lorraine })
        .await?
        .expect("patched doc present");
    assert_eq!(
        raw.get_document("address")?,
        &bson::doc! { "city": "Hill Valley", "zip": "1955" }
    );

    let new_id = ObjectId::new().to_hex();
    let record: Record<CborValue> = vec![
        (
            "full_name".to_string(),
            CborValue::Text("Biff Tannen".into()),
        ),
        ("city".to_string(), CborValue::Text("Hill Valley".into())),
        ("zip".to_string(), CborValue::Text("2015".into())),
    ]
    .into_iter()
    .collect();
    vista.insert_value(new_id.clone(), &record).await?;

    // Verify the raw BSON has the nested structure (not flattened keys).
    let raw = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": ObjectId::parse_str(&new_id)? })
        .await?
        .expect("inserted doc present");
    assert_eq!(raw.get_str("fullName")?, "Biff Tannen");
    let address = raw.get_document("address")?;
    assert_eq!(address.get_str("city")?, "Hill Valley");
    assert_eq!(address.get_str("zip")?, "2015");
    assert!(raw.get("city").is_none());
    assert!(raw.get("zip").is_none());

    // And reading it back through the vista surfaces the spec names again.
    let read = vista.get_value(new_id.clone()).await?.expect("read");
    assert_eq!(
        read.get("full_name"),
        Some(&CborValue::Text("Biff Tannen".into()))
    );
    assert_eq!(read.get("zip"), Some(&CborValue::Text("2015".into())));

    // `address: null` writes the whole sub-record as none: it is cleared.
    let clear: Record<CborValue> = vec![("address".to_string(), CborValue::Null)]
        .into_iter()
        .collect();
    vista.patch_value(new_id.clone(), &clear).await?;
    let raw = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": ObjectId::parse_str(&new_id)? })
        .await?
        .expect("cleared doc present");
    assert_eq!(raw.get("address"), Some(&bson::Bson::Null));

    teardown(&db, &name).await;
    Ok(())
}

/// A typed table whose column has a dotted alias (`city` at `address.city`),
/// wrapped with `from_table`, stores the column inside the `address`
/// sub-document, not as a literal `address.city` field, and reads it back.
#[tokio::test]
async fn a_dotted_alias_on_a_typed_table_writes_the_nested_path() -> TestResult {
    use vantage_table::column::core::Column;

    let (db, name) = setup().await;
    let table = Table::<MongoDB, EmptyEntity>::new("people", db.clone())
        .with_id_column("_id")
        .with_column(Column::<AnyMongoType>::new("city").with_alias("address.city"));
    let vista = db.vista_factory().from_table(table)?;
    let record: Record<CborValue> = [("city".to_string(), CborValue::Text("Paris".into()))]
        .into_iter()
        .collect();
    vista.insert_value("p1", &record).await?;
    let raw = db
        .collection::<bson::Document>("people")
        .find_one(bson::doc! { "_id": "p1" })
        .await?
        .expect("person");
    assert_eq!(
        raw.get_document("address")?,
        &bson::doc! { "city": "Paris" }
    );
    assert!(raw.get("address.city").is_none());
    assert_eq!(
        vista.get_value("p1").await?.unwrap()["city"],
        CborValue::Text("Paris".into())
    );

    teardown(&db, &name).await;
    Ok(())
}

/// A second insert of a stored id writes nothing and reports `Existed` with
/// the stored row, read back through the vista's column paths.
#[tokio::test]
async fn mongodb_insert_existing_id_reports_existed() -> TestResult {
    use vantage_table::column::core::Column;

    let (db, name) = setup().await;
    let table = Table::<MongoDB, EmptyEntity>::new("people", db.clone())
        .with_id_column("_id")
        .with_column(Column::<AnyMongoType>::new("city").with_alias("address.city"));
    let vista = db.vista_factory().from_table(table)?;
    let city = |c: &str| -> Record<CborValue> {
        [("city".to_string(), CborValue::Text(c.into()))]
            .into_iter()
            .collect()
    };

    let first = vista.insert_value("p1", &city("Paris")).await?;
    assert!(matches!(first, Inserted::Created(_)), "{first:?}");

    let again = vista.insert_value("p1", &city("Rome")).await?;
    let Inserted::Existed(stored) = again else {
        panic!("expected Existed, got {again:?}");
    };
    assert_eq!(stored["city"], CborValue::Text("Paris".into()));

    teardown(&db, &name).await;
    Ok(())
}

/// A path two levels deep (`place.geo.lat`) makes a `contains_one` inside a
/// `contains_one`: a patch merges into the stored `place.geo`, fields stored
/// beside it at either level stay, an insert builds the nested documents,
/// and an undeclared field at the inner level is refused.
#[tokio::test]
async fn a_two_level_nested_path_merges_at_each_level() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("venues")
        .insert_one(bson::doc! {
            "_id": "v1",
            "place": { "name": "Arena", "extra": 1, "geo": { "lat": 1.0, "lng": 2.0, "alt": 3.0 } },
        })
        .await?;
    let yaml = r#"
name: venue
columns:
  _id: { type: string, flags: [id] }
  venue: { type: string, mongo: { nested_path: place.name } }
  lat: { type: float, mongo: { nested_path: place.geo.lat } }
  lng: { type: float, mongo: { nested_path: place.geo.lng } }
mongo:
  collection: venues
"#;
    let vista = db.vista_factory().from_yaml(yaml)?;
    // The `contains_one` relations are sugar, not listed as references.
    assert!(
        vista.references().is_empty(),
        "{:?}",
        vista.references().keys()
    );
    let row = |pairs: Vec<(&str, CborValue)>| -> Record<CborValue> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    };
    let raw = |id: &'static str| {
        let db = db.clone();
        async move {
            db.collection::<bson::Document>("venues")
                .find_one(bson::doc! { "_id": id })
                .await
                .unwrap()
                .expect("venue")
        }
    };

    vista
        .patch_value("v1".to_string(), &row(vec![("lat", CborValue::Float(5.0))]))
        .await?;
    assert_eq!(
        raw("v1").await.get_document("place")?,
        &bson::doc! { "name": "Arena", "extra": 1, "geo": { "lat": 5.0, "lng": 2.0, "alt": 3.0 } }
    );

    vista
        .insert_value(
            "v2",
            &row(vec![
                ("venue", CborValue::Text("Hall".into())),
                ("lat", CborValue::Float(7.0)),
                ("lng", CborValue::Float(8.0)),
            ]),
        )
        .await?;
    assert_eq!(
        raw("v2").await.get_document("place")?,
        &bson::doc! { "name": "Hall", "geo": { "lat": 7.0, "lng": 8.0 } }
    );
    assert_eq!(
        vista.get_value("v2").await?.unwrap()["lat"],
        CborValue::Float(7.0)
    );

    let err = vista
        .patch_value(
            "v1".to_string(),
            &row(vec![("place.geo.alt", CborValue::Float(9.0))]),
        )
        .await
        .expect_err("an undeclared inner field is refused");
    assert!(err.is_forbidden(), "{err}");

    teardown(&db, &name).await;
    Ok(())
}

/// A nested column saved as null removes its field from the host; the
/// other fields stay.
#[tokio::test]
async fn null_removes_key() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("tags")
        .insert_one(bson::doc! { "_id": "t1", "name": { "en_US": "Bug", "de_DE": "Fehler" } })
        .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: tag
columns:
  _id: { type: string, flags: [id] }
  name_en: { type: string, nested_path: name.en_US }
  name_de: { type: string, nested_path: name.de_DE }
mongo:
  collection: tags
"#,
    )?;
    let null: Record<CborValue> = [("name_de".to_string(), CborValue::Null)]
        .into_iter()
        .collect();
    vista.patch_value("t1".to_string(), &null).await?;
    let stored = db
        .collection::<bson::Document>("tags")
        .find_one(bson::doc! { "_id": "t1" })
        .await?
        .expect("tag");
    assert_eq!(stored.get_document("name")?, &bson::doc! { "en_US": "Bug" });
    assert_eq!(
        vista.get_value("t1").await?.unwrap()["name_en"],
        CborValue::Text("Bug".into())
    );

    // What if the table declares the host too: `name` and `name.en_US` are
    // one path, projected once, and the nested column still reads its key.
    let with_host = db.vista_factory().from_yaml(
        r#"
name: tag
columns:
  _id: { type: string, flags: [id] }
  name: { type: json }
  label: { type: string, nested_path: name.en_US }
mongo:
  collection: tags
"#,
    )?;
    let row = with_host.get_value("t1").await?.expect("tag");
    assert_eq!(row["label"], CborValue::Text("Bug".into()), "{row:?}");
    assert_eq!(with_host.list_values().await?.len(), 1);

    // What if the host is written whole with a key no nested column reads:
    // the host is a free-form document, so the key is kept.
    let whole: Record<CborValue> = [(
        "name".to_string(),
        CborValue::Map(vec![
            ("en_US".into(), "X".into()),
            ("fr_FR".into(), "Y".into()),
        ]),
    )]
    .into_iter()
    .collect();
    with_host.patch_value("t1".to_string(), &whole).await?;
    let stored = db
        .collection::<bson::Document>("tags")
        .find_one(bson::doc! { "_id": "t1" })
        .await?
        .expect("tag");
    assert_eq!(
        stored.get_document("name")?,
        &bson::doc! { "en_US": "X", "fr_FR": "Y" }
    );

    // The table's select lists both, and MongoDB refuses a projection of a
    // path and its parent.
    {
        use vantage_expressions::traits::datasource::SelectableDataSource;
        use vantage_table::column::core::Column;
        let table = Table::<MongoDB, EmptyEntity>::new("tags", db.clone())
            .with_id_column("_id")
            .with_column_of::<AnyMongoType>("name")
            .with_column(Column::<AnyMongoType>::new("label").with_alias("name.en_US"));
        let rows = db.execute_select(&table.try_select()?).await?;
        assert_eq!(rows.len(), 1, "{rows:?}");
    }

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn a_nested_path_with_nothing_behind_it_reads_as_no_value() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("clients")
        .insert_many(vec![
            bson::doc! { "_id": "full", "address": { "city": "Riga" } },
            bson::doc! { "_id": "scalar", "address": "n/a" },
            bson::doc! { "_id": "missing" },
            bson::doc! { "_id": "no_city", "address": { "zip": "1001" } },
        ])
        .await?;
    let vista = db.vista_factory().from_yaml(
        r#"
name: client
columns:
  _id: { type: string, flags: [id] }
  city: { type: string, mongo: { nested_path: address.city } }
mongo:
  collection: clients
"#,
    )?;

    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows["full"].get("city"),
        Some(&CborValue::Text("Riga".into()))
    );
    for id in ["scalar", "missing", "no_city"] {
        assert!(
            matches!(rows[id].get("city"), None | Some(CborValue::Null)),
            "{id}: {:?}",
            rows[id]
        );
    }

    teardown(&db, &name).await;
    Ok(())
}

/// A nested_path root declared as a column is read at its own name, as its
/// nested columns are; one stored under another field is refused.
#[tokio::test]
async fn a_nested_path_root_stored_elsewhere_is_refused() -> TestResult {
    let (db, name) = setup().await;
    let err = db
        .vista_factory()
        .from_yaml(
            r#"
name: client
columns:
  _id: { type: string, flags: [id] }
  address: { type: json, mongo: { field: shipping } }
  city: { type: string, nested_path: address.city }
mongo:
  collection: clients
"#,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("a column stored under another name"), "{err}");

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_set_order_filters_results_with_replace_semantics() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    for (n, p) in [("Beta", 20i64), ("Alpha", 10), ("Gamma", 30)] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[
                    ("name", AnyMongoType::new(n.to_string())),
                    ("price", AnyMongoType::new(p)),
                ]),
            )
            .await?;
    }

    let mut vista = db.vista_factory().from_table(table)?;
    assert!(vista.capabilities().has(Capability::Order));

    vista.set_order(Some(("price", SortDirection::Ascending)))?;
    let rows = vista.list_values().await?;
    let names: Vec<String> = rows
        .values()
        .map(|r| match r.get("name") {
            Some(CborValue::Text(s)) => s.clone(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(
        names,
        vec!["Alpha".to_string(), "Beta".into(), "Gamma".into()]
    );

    vista.set_order(Some(("name", SortDirection::Descending)))?;
    let rows = vista.list_values().await?;
    let names: Vec<String> = rows
        .values()
        .map(|r| match r.get("name") {
            Some(CborValue::Text(s)) => s.clone(),
            _ => String::new(),
        })
        .collect();
    assert_eq!(
        names,
        vec!["Gamma".to_string(), "Beta".into(), "Alpha".into()]
    );

    vista.set_order(None)?;
    let _rows = vista.list_values().await?;

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_set_search_uses_regex() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    for n in ["Alpha", "Beta", "Gamma"] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[("name", AnyMongoType::new(n.to_string()))]),
            )
            .await?;
    }

    let mut vista = db.vista_factory().from_table(table)?;
    assert!(vista.capabilities().has(Capability::Search));

    vista.set_search(Some("amma"))?;
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 1, "only Gamma matches 'amma'");

    vista.set_search(Some("alpha"))?;
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 1, "only Alpha matches");

    vista.set_search(None)?;
    let rows = vista.list_values().await?;
    assert_eq!(rows.len(), 3);

    teardown(&db, &name).await;
    Ok(())
}

fn names(rows: &[(String, Record<CborValue>)]) -> Vec<String> {
    rows.iter()
        .map(|(_, r)| match r.get("name") {
            Some(CborValue::Text(s)) => s.clone(),
            _ => String::new(),
        })
        .collect()
}

#[tokio::test]
async fn vista_fetch_window_pages_through_the_set() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    for n in ["A", "B", "C", "D", "E"] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[("name", AnyMongoType::new(n.to_string()))]),
            )
            .await?;
    }

    let mut vista = db.vista_factory().from_table(table)?;
    assert!(vista.capabilities().has(Capability::Window));
    vista.set_order(Some(("name", SortDirection::Ascending)))?;

    assert_eq!(names(&vista.fetch_window(0, 2).await?.rows), vec!["A", "B"]);
    assert_eq!(names(&vista.fetch_window(2, 2).await?.rows), vec!["C", "D"]);
    let last = vista.fetch_window(4, 2).await?;
    assert_eq!(last.rows.len(), 1, "partial last window");
    assert_eq!(last.total, None);

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn vista_fetch_cursor_chains_pages_until_exhausted() -> TestResult {
    let (db, name) = setup().await;
    let table = product_table(db.clone());

    for n in ["A", "B", "C"] {
        table
            .insert_value(
                MongoId::from(ObjectId::new()),
                &rec(&[("name", AnyMongoType::new(n.to_string()))]),
            )
            .await?;
    }

    let mut vista = db.vista_factory().from_table(table)?;
    assert!(vista.capabilities().has(Capability::Cursor));
    vista.set_order(Some(("name", SortDirection::Ascending)))?;

    let (p1, tok1) = vista.fetch_cursor(None, 2).await?;
    assert_eq!(names(&p1.rows), vec!["A", "B"]);
    assert!(tok1.is_some());

    let (p2, tok2) = vista.fetch_cursor(tok1, 2).await?;
    assert_eq!(names(&p2.rows), vec!["C"], "partial last page exhausts");
    assert!(tok2.is_none());

    let err = vista
        .fetch_cursor(Some(CborValue::Integer(2.into())), 2)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("invalid fetch_cursor token"),
        "{err}"
    );

    teardown(&db, &name).await;
    Ok(())
}

/// An `orders` collection whose `lines` field is an embedded BSON array,
/// surfaced as a contains-many relation. MongoDB stores it natively.
fn orders_contained_table(db: MongoDB) -> Table<MongoDB, EmptyEntity> {
    Table::<MongoDB, EmptyEntity>::new("orders", db)
        .with_id_column("_id")
        .with_column_of::<AnyMongoType>("lines")
        .with_contained_many(
            "lines",
            "lines",
            |db| {
                Table::new("lines", db)
                    .with_column_of::<String>("sku")
                    .with_column_of::<i64>("qty")
            },
            None,
        )
}

fn line(sku: &str, qty: i64) -> CborValue {
    CborValue::Map(vec![
        (CborValue::Text("sku".into()), CborValue::Text(sku.into())),
        (
            CborValue::Text("qty".into()),
            CborValue::Integer(qty.into()),
        ),
    ])
}

#[tokio::test]
async fn contained_array_round_trips_on_mongo() -> TestResult {
    let (db, name) = setup().await;
    let vista = db
        .vista_factory()
        .from_table(orders_contained_table(db.clone()))?;
    assert!(vista.reference("lines").unwrap().kind.is_contained());

    // Insert a document with a native embedded array.
    let mut order = Record::new();
    order.insert(
        "lines".to_string(),
        CborValue::Array(vec![line("a", 1), line("b", 2)]),
    );
    vista.insert_value("o1", &order).await?;

    // The embedded array reads back natively (not a string).
    let doc = vista.get_value("o1").await?.unwrap();
    assert!(matches!(doc.get("lines"), Some(CborValue::Array(_))));
    let lines = vista.get_ref("lines", Some(&doc))?;
    assert_eq!(lines.list_values().await?.len(), 2);
    // Without a parent document, the bare target: no records, no writes.
    let bare = vista.get_ref("lines", None)?;
    assert!(bare.list_values().await?.is_empty());
    assert!(!bare.capabilities().has(vantage_vista::Capability::Insert));

    // Add a line — eager writeback $sets the whole array.
    let mut new = Record::new();
    new.insert("sku".to_string(), CborValue::Text("c".into()));
    new.insert("qty".to_string(), CborValue::Integer(3i64.into()));
    let id = lines.insert_return_id_value(&new).await?;
    assert_eq!(id, "2");

    let doc2 = vista.get_value("o1").await?.unwrap();
    let CborValue::Array(stored) = doc2.get("lines").unwrap() else {
        panic!("lines should be a BSON array");
    };
    assert_eq!(stored.len(), 3);

    // Patch one line; confirm it persisted.
    let mut patch = Record::new();
    patch.insert("qty".to_string(), CborValue::Integer(99i64.into()));
    lines.patch_value("0", &patch).await?;
    let doc3 = vista.get_value("o1").await?.unwrap();
    let lines3 = vista.get_ref("lines", Some(&doc3))?;
    assert_eq!(
        lines3.get_value("0").await?.unwrap().get("qty"),
        Some(&CborValue::Integer(99i64.into()))
    );

    // A line's length has no BSON form either.
    let length = duration(&TimeDelta::minutes(5));
    let patch = Record::from_iter([("qty".to_string(), length)]);
    let refused = lines3.patch_value("0", &patch).await.unwrap_err();
    assert!(
        refused.to_string().contains("MongoDB has no duration type"),
        "{refused}"
    );
    assert_eq!(vista.get_value("o1").await?.unwrap(), doc3);

    teardown(&db, &name).await;
    Ok(())
}

/// A write to a contained relation's host column goes through the contained
/// table: a line with a field the line table doesn't declare is refused, so
/// is a line that isn't a document, and the document stays as stored.
#[tokio::test]
async fn a_contained_host_takes_only_records_its_table_declares() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("orders")
        .insert_one(bson::doc! { "_id": "o1", "lines": [ { "sku": "a", "qty": 1 } ] })
        .await?;
    let yaml = r#"
name: orders
columns:
  _id: { type: string, flags: [id] }
  lines: { type: json }
mongo:
  collection: orders
contained:
  lines:
    host_column: lines
    kind: contains_many
    columns:
      sku: { type: string }
      qty: { type: int }
"#;
    let vista = db.vista_factory().from_yaml(yaml)?;
    let line = |extra: Option<(&str, CborValue)>| {
        let mut pairs = vec![
            (CborValue::Text("sku".into()), CborValue::Text("b".into())),
            (CborValue::Text("qty".into()), CborValue::Integer(2.into())),
        ];
        pairs.extend(extra.map(|(k, v)| (CborValue::Text(k.into()), v)));
        CborValue::Map(pairs)
    };
    let lines = |items: Vec<CborValue>| -> Record<CborValue> {
        [("lines".to_string(), CborValue::Array(items))]
            .into_iter()
            .collect()
    };

    let err = vista
        .patch_value(
            "o1".to_string(),
            &lines(vec![line(Some(("secret", CborValue::Text("x".into()))))]),
        )
        .await
        .expect_err("an undeclared line field is refused");
    assert!(err.to_string().contains("secret"), "{err}");
    vista
        .patch_value("o1".to_string(), &lines(vec![CborValue::Text("b".into())]))
        .await
        .expect_err("a line that isn't a document is refused");
    let stored = db
        .collection::<bson::Document>("orders")
        .find_one(bson::doc! { "_id": "o1" })
        .await?
        .expect("order");
    assert_eq!(stored.get_array("lines")?.len(), 1);

    vista
        .patch_value("o1".to_string(), &lines(vec![line(None)]))
        .await?;
    let stored = db
        .collection::<bson::Document>("orders")
        .find_one(bson::doc! { "_id": "o1" })
        .await?
        .expect("order");
    // The seed's `qty` is an Int32; the rewrite keeps the stored type.
    assert_eq!(
        stored.get_array("lines")?,
        &vec![bson::Bson::Document(bson::doc! { "sku": "b", "qty": 2i32 })]
    );

    teardown(&db, &name).await;
    Ok(())
}

/// A dotted key under a `contains_one` host (`address.city`) is checked by
/// the contained table and merged into the stored record: its other fields,
/// a field the table doesn't declare included, stay as stored. The dotted
/// key itself must be declared there.
#[tokio::test]
async fn a_dotted_contained_key_merges_into_the_stored_record() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("clients")
        .insert_one(bson::doc! {
            "_id": "c1",
            "address": { "city": "Hill Valley", "zip": "1985", "street": "Lyon Drive" },
        })
        .await?;
    let yaml = r#"
name: clients
columns:
  _id: { type: string, flags: [id] }
  address: { type: json }
mongo:
  collection: clients
contained:
  address:
    host_column: address
    kind: contains_one
    columns:
      city: { type: string }
      zip: { type: string }
"#;
    let vista = db.vista_factory().from_yaml(yaml)?;
    let one = |key: &str, value: &str| -> Record<CborValue> {
        [(key.to_string(), CborValue::Text(value.into()))]
            .into_iter()
            .collect()
    };
    vista
        .patch_value("c1".to_string(), &one("address.city", "Twin Pines"))
        .await?;
    let stored = db
        .collection::<bson::Document>("clients")
        .find_one(bson::doc! { "_id": "c1" })
        .await?
        .expect("client");
    assert_eq!(
        stored.get_document("address")?,
        &bson::doc! { "city": "Twin Pines", "zip": "1985", "street": "Lyon Drive" }
    );

    let err = vista
        .patch_value("c1".to_string(), &one("address.secret", "x"))
        .await
        .expect_err("an undeclared contained field is refused");
    assert!(err.to_string().contains("secret"), "{err}");

    teardown(&db, &name).await;
    Ok(())
}

#[tokio::test]
async fn contained_from_yaml_round_trips_on_mongo() -> TestResult {
    let (db, name) = setup().await;
    db.collection::<bson::Document>("orders")
        .insert_one(bson::doc! { "_id": "o1", "lines": [ { "sku": "a", "qty": 1 } ] })
        .await?;

    let yaml = r#"
name: orders
columns:
  _id: { type: string, flags: [id] }
  lines: { type: string }
mongo:
  collection: orders
contained:
  lines:
    host_column: lines
    kind: contains_many
    columns:
      sku: { type: string }
      qty: { type: int }
"#;
    let vista = db.vista_factory().from_yaml(yaml)?;
    assert!(vista.reference("lines").unwrap().kind.is_contained());

    let doc = vista.get_value("o1").await?.unwrap();
    let lines = vista.get_ref("lines", Some(&doc))?;
    assert_eq!(lines.list_values().await?.len(), 1);

    let mut line = Record::new();
    line.insert("sku".to_string(), CborValue::Text("b".into()));
    line.insert("qty".to_string(), CborValue::Integer(2i64.into()));
    lines.insert_return_id_value(&line).await?;

    let doc2 = vista.get_value("o1").await?.unwrap();
    let lines2 = vista.get_ref("lines", Some(&doc2))?;
    assert_eq!(lines2.list_values().await?.len(), 2);

    teardown(&db, &name).await;
    Ok(())
}
