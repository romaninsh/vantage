//! `lazy:` columns: computed by the Vista on every read, never stored.
#![cfg(feature = "rhai")]

use std::sync::Arc;

use ciborium::Value as CborValue;
use vantage_core::VantageError;
use vantage_dataset::{ReadableValueSet, WritableValueSet};
use vantage_memory::{MemoryStore, MemoryVistaFactory};
use vantage_types::Record;
use vantage_vista::{BuildContext, VistaFactory};

/// `total` and `big` chain; `product_ref` keys the has-one `product`.
const LINE: &str = r#"
name: line
id_column: id
columns:
  id: { type: string, flags: [id] }
  pnum: { type: int }
  qty: { type: int }
  total: { type: int, lazy: "row.qty * 2" }
  big: { type: bool, lazy: "row.total > 4" }
  product_ref: { type: string, lazy: "\"p\" + row.pnum" }
references:
  product: { table: product, kind: has_one, foreign_key: product_ref }
"#;

#[tokio::test]
async fn lazy_columns_are_computed_on_read_and_never_stored() {
    let store = MemoryStore::new();
    let lines = MemoryVistaFactory::new(store.clone())
        .from_yaml(LINE)
        .unwrap();
    let column = lines.column("total").unwrap();
    assert!(column.is_computed());
    assert_eq!(column.expression(), Some("row.qty * 2"));

    let rec: Record<CborValue> = [
        ("pnum".to_string(), CborValue::Integer(1.into())),
        ("qty".to_string(), CborValue::Integer(3.into())),
        ("total".to_string(), CborValue::Integer(99.into())),
    ]
    .into_iter()
    .collect();
    lines.insert_value("l1", &rec).await.unwrap();

    let stored = store.table("line").get("l1").unwrap();
    assert!(!stored.contains_key("total"), "{stored:?}");
    let read = lines.get_value("l1").await.unwrap().unwrap();
    assert_eq!(read.get("total"), Some(&CborValue::Integer(6.into())));
    assert_eq!(read.get("big"), Some(&CborValue::Bool(true)));
    assert_eq!(read.get("product_ref"), Some(&CborValue::Text("p1".into())));
}

/// A list computes `lazy:` columns before it drops the binary ones, so a
/// size read off the bytes is listed while the bytes aren't.
#[tokio::test]
async fn a_lazy_column_over_a_binary_one_is_listed() {
    let store = MemoryStore::new();
    let files = MemoryVistaFactory::new(store.clone())
        .from_yaml(
            "name: files\nid_column: id\ncolumns:\n  id: { type: string, flags: [id] }\n  \
             content: { type: binary }\n  size: { type: int, lazy: \"row.content.len()\" }\n",
        )
        .unwrap();
    let rec: Record<CborValue> = [("content".to_string(), CborValue::Bytes(vec![1, 2, 3]))]
        .into_iter()
        .collect();
    files.insert_value("f1", &rec).await.unwrap();
    let listed = files.list_values().await.unwrap();
    assert_eq!(
        listed["f1"].get("size"),
        Some(&CborValue::Integer(3.into()))
    );
    assert!(!listed["f1"].contains_key("content"), "{listed:?}");
}

/// The build context reaches a reference target: its `lazy:` column calls
/// `twice`, which only the given host has.
#[tokio::test]
async fn a_reference_target_compiles_its_lazy_columns_on_the_given_host() {
    const PRODUCT: &str = r#"
name: product
columns:
  id: { type: string, flags: [id] }
  n: { type: int }
  doubled: { type: int, lazy: "twice(row.n)" }
"#;
    let host = vantage_rhai::Host::builder(vantage_rhai::Limits::background())
        .vocab_fn(|engine| {
            engine.register_fn("twice", |x: i64| x * 2);
        })
        .build();
    let cx = BuildContext::default().with_script_host(Arc::new(host));
    let store = MemoryStore::new();
    let factory = MemoryVistaFactory::new(store.clone());
    let products = factory
        .build_from_spec_in(serde_yaml_ng::from_str(PRODUCT).unwrap(), &cx)
        .unwrap();
    let rec: Record<CborValue> = [("n".to_string(), CborValue::Integer(2.into()))]
        .into_iter()
        .collect();
    products.insert_value("p1", &rec).await.unwrap();
    let lines = factory
        .build_from_spec_in(serde_yaml_ng::from_str(LINE).unwrap(), &cx)
        .unwrap();
    let line: Record<CborValue> = [
        ("pnum".to_string(), CborValue::Integer(1.into())),
        ("qty".to_string(), CborValue::Integer(1.into())),
    ]
    .into_iter()
    .collect();
    lines.insert_value("l1", &line).await.unwrap();
    let line = lines.get_value("l1").await.unwrap().unwrap();

    let product = lines.get_ref("product", Some(&line)).unwrap();
    let read = product.get_value("p1").await.unwrap().unwrap();
    assert_eq!(read.get("doubled"), Some(&CborValue::Integer(4.into())));
}

#[tokio::test]
async fn an_expression_that_does_not_compile_fails_the_build() {
    let f = MemoryVistaFactory::new(MemoryStore::new());
    let Err(err) = f.from_yaml(&LINE.replace("row.qty * 2", "row.qty *")) else {
        panic!("a broken script must fail the build");
    };
    assert!(names_column(&err, "total"), "{err:?}");
}

fn names_column(err: &VantageError, column: &str) -> bool {
    err.context
        .get("column")
        .is_some_and(|v| v.trim_matches('"') == column)
}
