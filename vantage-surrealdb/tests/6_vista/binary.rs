//! `type: binary` columns: bytes in, the same bytes out, no value as `NONE`,
//! text refused, and lists that don't ask for them.

use ciborium::Value as CborValue;
use futures::StreamExt;
use vantage_dataset::prelude::*;
use vantage_types::Record;
use vantage_vista::{Capability, Vista, VistaChange, VistaFactory};

use super::{TestResult, setup};
use crate::typed_writes::define;

/// A `photo` table whose `content` field is `option<bytes>`, as a vista.
async fn files() -> Vista {
    let (db, _) = setup().await;
    define(
        &db,
        "DEFINE TABLE photo SCHEMAFULL; \
         DEFINE FIELD name ON photo TYPE string; \
         DEFINE FIELD content ON photo TYPE option<bytes>;",
    )
    .await
    .expect("photo table defined");
    db.vista_factory()
        .from_yaml(
            "name: photo\ncolumns:\n  id: { type: thing, flags: [id] }\n  \
             name: { type: string }\n  content: { type: binary }\n",
        )
        .expect("binary vista loads")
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
    matches!(
        value,
        None | Some(CborValue::Null) | Some(CborValue::Tag(6, _))
    )
}

#[tokio::test]
async fn bytes_round_trip() -> TestResult {
    let vista = files().await;
    let bytes: Vec<u8> = (0..300_000).map(|i| (i % 256) as u8).collect();
    vista
        .insert_value("a", &row("a.bin", CborValue::Bytes(bytes.clone())))
        .await?;
    let got = vista.get_value("a").await?.expect("inserted");
    assert!(got["content"] == CborValue::Bytes(bytes), "bytes differ");
    Ok(())
}

/// A file at Vantage's 20 MB limit comes back whole: the reply is over the
/// WebSocket library's default 16 MiB message size.
#[tokio::test]
async fn a_20_mb_file_round_trips() -> TestResult {
    let vista = files().await;
    let bytes: Vec<u8> = (0..20 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    vista
        .insert_value("big", &row("big.bin", CborValue::Bytes(bytes.clone())))
        .await?;
    let got = vista.get_value("big").await?.expect("inserted");
    assert!(got["content"] == CborValue::Bytes(bytes), "bytes differ");
    Ok(())
}

#[tokio::test]
async fn null_stays_null() -> TestResult {
    let vista = files().await;
    vista
        .insert_value("n", &row("none", CborValue::Null))
        .await?;
    let got = vista.get_value("n").await?.expect("inserted");
    assert!(is_none(got.get("content")), "{:?}", got.get("content"));
    Ok(())
}

#[tokio::test]
async fn empty_text_stores_null() -> TestResult {
    let vista = files().await;
    vista
        .insert_value("a", &row("a.bin", CborValue::Bytes(vec![1, 2])))
        .await?;
    let cleared: Record<CborValue> = [("content".to_string(), CborValue::Text(String::new()))]
        .into_iter()
        .collect();
    vista.patch_value("a", &cleared).await?;
    let got = vista.get_value("a").await?.expect("inserted");
    assert!(is_none(got.get("content")), "{:?}", got.get("content"));
    Ok(())
}

/// Text is not taken for bytes, on insert or patch; a long value is cut in
/// the message.
#[tokio::test]
async fn text_is_refused() -> TestResult {
    let vista = files().await;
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
    Ok(())
}

/// A list, a window and the previewed SELECT leave the binary column out; a
/// get of one row reads it.
#[tokio::test]
async fn a_list_does_not_read_the_column() -> TestResult {
    let vista = files().await;
    let bytes = CborValue::Bytes(vec![7; 16]);
    vista
        .insert_value("a", &row("a.bin", bytes.clone()))
        .await?;

    let query = vista.preview().query.expect("a SELECT");
    assert!(!query.contains("content"), "{query}");
    assert!(query.contains("name"), "{query}");

    let listed = vista.list_values().await?;
    let (_, first) = listed.first().expect("one row");
    assert!(!first.contains_key("content"), "{listed:?}");
    assert_eq!(first["name"], CborValue::Text("a.bin".into()));
    let window = vista.fetch_window(0, 10).await?;
    let (_, windowed) = &window.rows[0];
    assert!(!windowed.contains_key("content"), "{windowed:?}");

    let one = vista.get_value("a").await?.expect("inserted");
    assert_eq!(one["content"], bytes);
    Ok(())
}

/// The server's change event carries the bytes; the vista's doesn't.
#[tokio::test]
async fn a_change_event_carries_no_bytes() -> TestResult {
    let vista = files().await;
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
    Ok(())
}

#[tokio::test]
async fn advertises_binary() -> TestResult {
    let vista = files().await;
    assert!(vista.capabilities().has(Capability::Binary));
    Ok(())
}
