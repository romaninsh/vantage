//! `type: binary` columns: bytes in, the same bytes out (BSON binary, generic
//! subtype), no value as null, text refused, and lists that don't ask for
//! them. Requires a running MongoDB; set `MONGODB_URL` (defaults to
//! `mongodb://localhost:27017`). Each test runs against a fresh randomised
//! database and drops it on the way out.

#![cfg(feature = "vista")]

use std::error::Error;
use std::sync::{Arc, Mutex};

use bson::oid::ObjectId;
use bson::spec::BinarySubtype;
use bson::{Bson, Document, doc};
use ciborium::Value as CborValue;
use futures_util::StreamExt;
use mongodb::event::EventHandler;
use mongodb::event::command::CommandEvent;
use mongodb::options::ClientOptions;
use vantage_dataset::prelude::*;
use vantage_mongodb::MongoDB;
use vantage_mongodb::vista::MongoVistaSpec;
use vantage_table::table::{RollupOp, Table};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{Capability, Vista, VistaChange, VistaFactory};

type TestResult = std::result::Result<(), Box<dyn Error>>;

const FILES: &str = "name: photo\ncolumns:\n  _id: { type: string, flags: [id] }\n  \
                     name: { type: string }\n  content: { type: binary }\n";

fn mongo_url() -> String {
    std::env::var("MONGODB_URL").unwrap_or_else(|_| "mongodb://localhost:27017".into())
}

async fn files() -> (MongoDB, Vista) {
    let db_name = format!("vantage_vista_binary_{}", ObjectId::new().to_hex());
    let db = MongoDB::connect(&mongo_url(), &db_name)
        .await
        .expect("connect mongo");
    let vista = db
        .vista_factory()
        .from_yaml(FILES)
        .expect("binary vista loads");
    (db, vista)
}

/// A connection that records the projection of each `find` it sends.
async fn watched_db() -> (MongoDB, Arc<Mutex<Vec<Option<Document>>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let mut options = ClientOptions::parse(mongo_url()).await.expect("mongo url");
    let log = sent.clone();
    options.command_event_handler = Some(EventHandler::callback(move |event| {
        if let CommandEvent::Started(started) = event
            && started.command_name == "find"
        {
            let projection = started.command.get_document("projection").ok().cloned();
            log.lock().unwrap().push(projection);
        }
    }));
    let client = mongodb::Client::with_options(options).expect("mongo client");
    let db_name = format!("vantage_vista_binary_{}", ObjectId::new().to_hex());
    (MongoDB::new(client, &db_name), sent)
}

async fn teardown(db: &MongoDB) {
    db.database()
        .drop()
        .await
        .unwrap_or_else(|e| eprintln!("drop: {e}"));
}

fn row(name: &str, content: CborValue) -> Record<CborValue> {
    [
        ("name".to_string(), CborValue::Text(name.into())),
        ("content".to_string(), content),
    ]
    .into_iter()
    .collect()
}

fn is_none(value: Option<&CborValue>) -> bool {
    matches!(value, None | Some(CborValue::Null))
}

/// The stored field, as the driver reads it.
async fn stored(db: &MongoDB, id: &str) -> Option<Bson> {
    db.doc_collection("photo")
        .find_one(doc! { "_id": id })
        .await
        .expect("find_one")
        .and_then(|d| d.get("content").cloned())
}

#[tokio::test]
async fn bytes_round_trip() -> TestResult {
    let (db, vista) = files().await;
    let bytes: Vec<u8> = (0..300_000).map(|i| (i % 256) as u8).collect();
    vista
        .insert_value("a", &row("a.bin", CborValue::Bytes(bytes.clone())))
        .await?;
    let got = vista.get_value("a").await?.expect("inserted");
    assert!(got["content"] == CborValue::Bytes(bytes), "bytes differ");
    match stored(&db, "a").await {
        Some(Bson::Binary(bin)) => assert_eq!(bin.subtype, BinarySubtype::Generic),
        other => panic!("stored as {other:?}"),
    }
    teardown(&db).await;
    Ok(())
}

/// A file at MongoDB's 12 MB limit comes back whole.
#[tokio::test]
async fn a_12_mb_file_round_trips() -> TestResult {
    let (db, vista) = files().await;
    let bytes: Vec<u8> = (0..12 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    vista
        .insert_value("big", &row("big.bin", CborValue::Bytes(bytes.clone())))
        .await?;
    let got = vista.get_value("big").await?.expect("inserted");
    assert!(got["content"] == CborValue::Bytes(bytes), "bytes differ");
    teardown(&db).await;
    Ok(())
}

#[tokio::test]
async fn null_stays_null() -> TestResult {
    let (db, vista) = files().await;
    vista
        .insert_value("n", &row("none", CborValue::Null))
        .await?;
    let got = vista.get_value("n").await?.expect("inserted");
    assert!(is_none(got.get("content")), "{:?}", got.get("content"));
    teardown(&db).await;
    Ok(())
}

#[tokio::test]
async fn empty_text_stores_null() -> TestResult {
    let (db, vista) = files().await;
    vista
        .insert_value("a", &row("a.bin", CborValue::Bytes(vec![1, 2])))
        .await?;
    let cleared: Record<CborValue> = [("content".to_string(), CborValue::Text(String::new()))]
        .into_iter()
        .collect();
    vista.patch_value("a", &cleared).await?;
    let got = vista.get_value("a").await?.expect("inserted");
    assert!(is_none(got.get("content")), "{:?}", got.get("content"));
    assert_eq!(stored(&db, "a").await, Some(Bson::Null));
    teardown(&db).await;
    Ok(())
}

/// Text is not taken for bytes, on insert or patch; a long value is cut in
/// the message.
#[tokio::test]
async fn text_is_refused() -> TestResult {
    let (db, vista) = files().await;
    let err = vista
        .insert_value("t", &row("t.txt", CborValue::Text("abc".into())))
        .await
        .expect_err("refused");
    assert!(err.is_invalid_value(), "{err:?}");
    assert!(err.to_string().contains("expected bytes"), "{err}");
    assert!(err.to_string().contains("content"), "{err}");
    assert!(vista.get_value("t").await?.is_none());

    let long = CborValue::Text("x".repeat(10_000));
    let err = vista
        .insert_value("t", &row("t.txt", long))
        .await
        .expect_err("refused")
        .to_string();
    assert!(err.contains("expected bytes") && err.len() < 1_000, "{err}");

    vista
        .insert_value("t", &row("t.txt", CborValue::Null))
        .await?;
    let partial: Record<CborValue> = [("content".to_string(), CborValue::Text("abc".into()))]
        .into_iter()
        .collect();
    let err = vista.patch_value("t", &partial).await.expect_err("refused");
    assert!(err.to_string().contains("expected bytes"), "{err}");
    teardown(&db).await;
    Ok(())
}

/// A declared column of another type holding another binary subtype (a UUID)
/// is not a `binary` column: a row read and written back keeps its subtype.
#[tokio::test]
async fn another_binary_subtype_is_untouched() -> TestResult {
    let (db, _) = files().await;
    let vista = db
        .vista_factory()
        .from_yaml(&format!("{FILES}  token: {{ type: string }}\n"))?;
    let uuid = Bson::Binary(bson::Binary {
        subtype: BinarySubtype::Uuid,
        bytes: vec![9; 16],
    });
    db.doc_collection("photo")
        .insert_one(doc! { "_id": "u", "name": "u", "token": uuid.clone() })
        .await?;
    let read = vista.get_value("u").await?.expect("stored");
    assert_eq!(read["token"], CborValue::Bytes(vec![9; 16]));
    vista.replace_value("u", &read).await?;
    let token = db
        .doc_collection("photo")
        .find_one(doc! { "_id": "u" })
        .await?
        .and_then(|d| d.get("token").cloned());
    assert_eq!(token, Some(uuid));
    teardown(&db).await;
    Ok(())
}

/// The list, a window and both cursor pages send `{ content: 0 }`.
#[tokio::test]
async fn every_list_read_leaves_the_column_out() -> TestResult {
    let (db, sent) = watched_db().await;
    let vista = db.vista_factory().from_yaml(FILES)?;
    for id in ["a", "b", "c"] {
        vista
            .insert_value(id, &row(id, CborValue::Bytes(vec![1; 8])))
            .await?;
    }
    sent.lock().unwrap().clear();
    vista.list_values().await?;
    vista.fetch_window(0, 2).await?;
    let (_, token) = vista.fetch_cursor(None, 2).await?;
    vista.fetch_cursor(token, 2).await?;
    let projections = sent.lock().unwrap().clone();
    assert_eq!(projections.len(), 4, "{projections:?}");
    for projection in projections {
        assert_eq!(projection, Some(doc! { "content": 0 }));
    }
    teardown(&db).await;
    Ok(())
}

/// A roll-up MongoDB can't compute still fails a list of a table with a
/// binary column, rather than being dropped from it.
#[tokio::test]
async fn a_roll_up_still_fails_a_list() -> TestResult {
    let (db, _) = files().await;
    let table = Table::<MongoDB, EmptyEntity>::new("photo", db.clone())
        .with_id_column("_id")
        .with_column_of::<String>("name")
        .with_column_of::<Vec<u8>>("content")
        .with_many("orders", "photo_id", |db| {
            Table::<MongoDB, EmptyEntity>::new("order", db)
        })
        .with_rollup("orders", "orders", RollupOp::Count, None, None)?;
    let vista = db.vista_factory().from_table(table)?;
    for err in [
        vista.list_values().await.expect_err("refused"),
        vista.fetch_window(0, 2).await.expect_err("refused"),
        vista.fetch_cursor(None, 2).await.expect_err("refused"),
    ] {
        assert!(
            err.to_string()
                .contains("rollup columns aren't supported on MongoDB yet"),
            "{err:?}"
        );
    }
    teardown(&db).await;
    Ok(())
}

/// A reference read asks for the key column by name, so it reads the key
/// even where the source table left that column inactive.
#[tokio::test]
async fn a_reference_read_of_an_inactive_key_still_reads_it() -> TestResult {
    let (db, _) = files().await;
    db.doc_collection("client")
        .insert_one(doc! { "_id": "ann", "name": "Ann" })
        .await?;
    db.doc_collection("client_order")
        .insert_one(doc! { "_id": "o1", "client_id": "ann", "note": "x" })
        .await?;
    let clients = |db: MongoDB| {
        Table::<MongoDB, EmptyEntity>::new("client", db)
            .with_id_column("_id")
            .with_column_of::<String>("name")
    };
    let orders = Table::<MongoDB, EmptyEntity>::new("client_order", db.clone())
        .with_id_column("_id")
        .with_column_of::<String>("client_id")
        .with_column_of::<String>("note")
        .with_one("client", "client_id", clients)
        .with_active_columns(&["note"])?;
    let found = orders
        .get_ref_as::<EmptyEntity>("client")?
        .list_values()
        .await?;
    assert_eq!(found.len(), 1, "{found:?}");
    teardown(&db).await;
    Ok(())
}

/// A list keeps the active set its table chose: an inactive stored column
/// stays out, besides the binary one.
#[tokio::test]
async fn a_list_keeps_the_callers_active_set() -> TestResult {
    let (db, _) = files().await;
    let table = Table::<MongoDB, EmptyEntity>::new("photo", db.clone())
        .with_id_column("_id")
        .with_column_of::<String>("name")
        .with_column_of::<i64>("price")
        .with_column_of::<Vec<u8>>("content")
        .with_active_columns(&["name", "content"])?;
    let query = db.vista_factory().from_table(table)?.preview().query;
    let query = query.expect("a find");
    assert!(
        query.contains(r#""price": 0"#) && query.contains(r#""content": 0"#),
        "{query}"
    );
    teardown(&db).await;
    Ok(())
}

/// A list, a window and the previewed find leave the binary column out; a
/// get of one row reads it.
#[tokio::test]
async fn a_list_does_not_read_the_column() -> TestResult {
    let (db, vista) = files().await;
    let bytes = CborValue::Bytes(vec![7; 16]);
    vista
        .insert_value("a", &row("a.bin", bytes.clone()))
        .await?;

    let query = vista.preview().query.expect("a find");
    assert!(query.contains(r#""content": 0"#), "{query}");

    let listed = vista.list_values().await?;
    assert!(!listed["a"].contains_key("content"), "{listed:?}");
    assert_eq!(listed["a"]["name"], CborValue::Text("a.bin".into()));
    let window = vista.fetch_window(0, 10).await?;
    let (_, windowed) = &window.rows[0];
    assert!(!windowed.contains_key("content"), "{windowed:?}");

    let one = vista.get_value("a").await?.expect("inserted");
    assert_eq!(one["content"], bytes);
    teardown(&db).await;
    Ok(())
}

/// A table without binary columns reads whole documents, as before: no
/// projection is sent.
#[tokio::test]
async fn a_list_without_binary_columns_sends_no_projection() -> TestResult {
    let (db, _) = files().await;
    let table = Table::<MongoDB, EmptyEntity>::new("product", db.clone())
        .with_column_of::<String>("name")
        .with_column_of::<i64>("price");
    let query = db
        .vista_factory()
        .from_table(table)?
        .preview()
        .query
        .expect("a find");
    assert_eq!(query, "db.product.find({})");
    teardown(&db).await;
    Ok(())
}

/// The change stream's document carries the bytes; the vista's event doesn't.
#[tokio::test]
async fn a_change_event_carries_no_bytes() -> TestResult {
    let (db, vista) = files().await;
    let mut stream = vista.watch().await?;
    vista
        .insert_value("a", &row("a.bin", CborValue::Bytes(vec![1; 64])))
        .await?;
    let change = tokio::time::timeout(std::time::Duration::from_secs(3), stream.next())
        .await?
        .expect("watch stream open")?;
    match change {
        VistaChange::Inserted { value, .. } => {
            assert!(!value.contains_key("content"), "{value:?}");
            assert_eq!(value["name"], CborValue::Text("a.bin".into()));
        }
        other => panic!("expected Inserted, got {other:?}"),
    }
    teardown(&db).await;
    Ok(())
}

#[tokio::test]
async fn advertises_binary() -> TestResult {
    let (db, vista) = files().await;
    assert!(vista.capabilities().has(Capability::Binary));
    teardown(&db).await;
    Ok(())
}

/// A pipeline view takes no writes, so it doesn't advertise `Binary`.
#[tokio::test]
async fn a_pipeline_view_does_not_advertise_binary() -> TestResult {
    let (db, _) = files().await;
    let spec: MongoVistaSpec = serde_yaml_ng::from_str(&format!(
        "{FILES}mongo:\n  collection: photo\n  pipeline:\n    - $match: {{ name: {{ $exists: true }} }}\n"
    ))?;
    let view = db.vista_factory().build_from_spec(spec)?;
    assert!(!view.capabilities().has(Capability::Binary));
    teardown(&db).await;
    Ok(())
}
