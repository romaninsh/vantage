//! A dotted condition into a `json` column reads the nested map; a column
//! declared with a dot in its name is a flat cell, not a path.

use ciborium::Value as CborValue;
use vantage_dataset::ReadableValueSet;
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_types::Record;
use vantage_vista::{FilterOp, Vista, VistaFactory};

fn map(pairs: &[(&str, CborValue)]) -> CborValue {
    CborValue::Map(
        pairs
            .iter()
            .map(|(k, v)| (CborValue::Text(k.to_string()), v.clone()))
            .collect(),
    )
}

fn event(kind: Option<&str>, size: i64) -> Record<CborValue> {
    let mut data = vec![("size", CborValue::Integer(size.into()))];
    if let Some(kind) = kind {
        data.push(("type", CborValue::Text(kind.into())));
    }
    [("payload".to_string(), map(&[("data", map(&data))]))]
        .into_iter()
        .collect()
}

fn events(columns: &str, extra: Vec<(&str, Record<CborValue>)>) -> Vista {
    let store = MemoryStore::new();
    let table = store.table("events");
    table.upsert("e1", event(Some("image.uploaded"), 5));
    table.upsert("e2", event(Some("image.deleted"), 7));
    table.upsert("e3", event(None, 5));
    for (id, row) in extra {
        table.upsert(id, row);
    }
    let yaml = format!(
        "name: events\nid_column: id\ncolumns:\n  id: {{ type: string, flags: [id] }}\n{columns}"
    );
    MemoryVistaFactory::new(store).from_yaml(&yaml).unwrap()
}

async fn ids(vista: Vista, column: &str, op: FilterOp, value: CborValue) -> Vec<String> {
    let narrowed = vista.with_condition(column, op, value).unwrap();
    let mut ids: Vec<String> = narrowed.list_values().await.unwrap().into_keys().collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn a_dotted_where_into_a_json_column_filters() {
    let vista = events("  payload: { type: json }\n", Vec::new());
    let text = |s: &str| CborValue::Text(s.into());
    assert_eq!(
        ids(
            vista.clone(),
            "payload.data.type",
            FilterOp::Eq,
            text("image.uploaded")
        )
        .await,
        ["e1"]
    );
    assert_eq!(
        ids(
            vista.clone(),
            "payload.data.size",
            FilterOp::Eq,
            CborValue::Integer(5.into())
        )
        .await,
        ["e1", "e3"]
    );
    assert_eq!(
        ids(vista, "payload.data.type", FilterOp::Is, CborValue::Null).await,
        ["e3"]
    );
}

#[tokio::test]
async fn a_dotted_where_on_an_imported_column_reads_its_own_cell() {
    let text = |s: &str| CborValue::Text(s.into());
    // An imported cell is there, null or not; the store's lookup has no
    // schema, so it reads a path only when a row lacks the cell.
    let nested: Record<CborValue> = [
        ("payload".to_string(), map(&[("kind", text("x"))])),
        ("payload.kind".to_string(), CborValue::Null),
    ]
    .into_iter()
    .collect();
    let flat: Record<CborValue> = [("payload.kind".to_string(), text("y"))]
        .into_iter()
        .collect();
    let vista = events(
        "  payload: { type: json }\n  payload.kind: { type: string }\n",
        vec![("e4", nested), ("e5", flat)],
    );
    assert!(
        ids(vista.clone(), "payload.kind", FilterOp::Eq, text("x"))
            .await
            .is_empty(),
        "`kind` inside `payload` isn't the declared `payload.kind`"
    );
    assert_eq!(
        ids(vista, "payload.kind", FilterOp::Eq, text("y")).await,
        ["e5"]
    );
}
