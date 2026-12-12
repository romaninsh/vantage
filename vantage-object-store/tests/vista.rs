//! The objects table as a vista, live against MinIO (see `minio.rs` for
//! the setup). Each test skips, saying so, when `OBJECT_STORE_TEST_URL` is
//! unset.

mod common;

use std::io::Cursor;

use ciborium::Value as CborValue;
use common::{opts, prefix};
use vantage_dataset::{ReadableValueSet, WritableValueSet};
use vantage_object_store::{
    Auth, KeyPrefix, ObjectStore, ObjectStoreVistaFactory, ObjectTableSpec, StoreConfig,
};
use vantage_types::Record;
use vantage_vista::{BuildContext, Condition, FilterOp, SortDirection, Vista, VistaQuery};

fn store(test: &str) -> Option<ObjectStore> {
    let Ok(url) = std::env::var("OBJECT_STORE_TEST_URL") else {
        eprintln!(
            "{test}: skipped, OBJECT_STORE_TEST_URL is unset \
             (see vantage-object-store/scripts/start.sh)"
        );
        return None;
    };
    let access_key = std::env::var("OBJECT_STORE_TEST_ACCESS_KEY")
        .expect("OBJECT_STORE_TEST_ACCESS_KEY must be set with OBJECT_STORE_TEST_URL");
    let secret_key = std::env::var("OBJECT_STORE_TEST_SECRET_KEY")
        .expect("OBJECT_STORE_TEST_SECRET_KEY must be set with OBJECT_STORE_TEST_URL");
    Some(
        ObjectStore::new(StoreConfig {
            url,
            auth: Auth::Keys {
                access_key,
                secret_key,
            },
            region: "auto".into(),
        })
        .unwrap(),
    )
}

/// Puts each key (under `root`) as a one-byte JPEG.
async fn put_all(store: &ObjectStore, root: &str, keys: &[&str]) {
    for key in keys {
        store
            .put_from(
                &format!("{root}{key}"),
                Cursor::new(vec![1u8]),
                1,
                opts("image/jpeg", None),
            )
            .await
            .unwrap();
    }
}

async fn delete_all(store: &ObjectStore, root: &str, keys: &[&str]) {
    for key in keys {
        store.delete(&format!("{root}{key}")).await.unwrap();
    }
}

fn table(store: &ObjectStore, prefix: &str, public_url: Option<&str>) -> Vista {
    ObjectStoreVistaFactory::new(store.clone())
        .build_from_spec_in(
            ObjectTableSpec {
                name: "icons".into(),
                datasource: Some("media".into()),
                prefix: prefix.into(),
                public_url: public_url.map(str::to_string),
                cache_control: None,
            },
            &BuildContext::default(),
        )
        .unwrap()
}

fn keys(rows: &indexmap::IndexMap<String, Record<CborValue>>) -> Vec<&str> {
    rows.keys().map(String::as_str).collect()
}

#[tokio::test]
async fn rows_have_keys_without_prefix() {
    let Some(store) = store("rows_have_keys_without_prefix") else {
        return;
    };
    let root = prefix("vista_rows");
    let objects = ["icons/a.jpg", "icons/b.jpg", "other/c"];
    put_all(&store, &root, &objects).await;

    let icons = table(&store, &format!("{root}icons/"), None);
    let rows = icons.list_values().await.unwrap();
    assert_eq!(keys(&rows), ["a.jpg", "b.jpg"]);
    let a = &rows["a.jpg"];
    assert_eq!(a["key"], CborValue::Text("a.jpg".into()));
    assert_eq!(a["size"], CborValue::Integer(1.into()));
    assert!(matches!(&a["etag"], CborValue::Text(e) if !e.is_empty()));
    assert!(matches!(&a["modified"], CborValue::Tag(0, _)));
    assert_eq!(icons.count().await.unwrap(), 2);

    delete_all(&store, &root, &objects).await;
}

#[tokio::test]
async fn get_by_key_fills_content_type() {
    let Some(store) = store("get_by_key_fills_content_type") else {
        return;
    };
    let root = prefix("vista_get");
    put_all(&store, &root, &["a.jpg"]).await;
    let icons = table(&store, &root, None);

    let row = icons.get_value("a.jpg").await.unwrap().expect("found");
    assert_eq!(row["content_type"], CborValue::Text("image/jpeg".into()));
    // A listing doesn't carry the type.
    let listed = icons.list_values().await.unwrap();
    assert_eq!(listed["a.jpg"]["content_type"], CborValue::Null);
    assert!(icons.get_value("missing.jpg").await.unwrap().is_none());
    // A caller's key is checked like any other.
    assert!(icons.get_value("../a.jpg").await.is_err());

    delete_all(&store, &root, &["a.jpg"]).await;
}

#[tokio::test]
async fn url_column() {
    let Some(store) = store("url_column") else {
        return;
    };
    let root = prefix("vista_url");
    put_all(&store, &root, &["a.jpg"]).await;

    let public = table(&store, &root, Some("https://x/icons"));
    let rows = public.list_values().await.unwrap();
    assert_eq!(
        rows["a.jpg"]["url"],
        CborValue::Text("https://x/icons/a.jpg".into())
    );
    let row = public.get_value("a.jpg").await.unwrap().unwrap();
    assert_eq!(row["url"], CborValue::Text("https://x/icons/a.jpg".into()));

    let private = table(&store, &root, None);
    assert!(private.column("url").is_none());
    assert!(!private.list_values().await.unwrap()["a.jpg"].contains_key("url"));

    delete_all(&store, &root, &["a.jpg"]).await;
}

#[tokio::test]
async fn ascending_key_order_is_accepted() {
    let Some(store) = store("ascending_key_order_is_accepted") else {
        return;
    };
    let root = prefix("vista_asc");
    let objects = ["c", "a", "b"];
    put_all(&store, &root, &objects).await;

    let ordered = table(&store, &root, None)
        .with_order("key", SortDirection::Ascending)
        .unwrap();
    assert_eq!(keys(&ordered.list_values().await.unwrap()), ["a", "b", "c"]);

    delete_all(&store, &root, &objects).await;
}

#[tokio::test]
async fn descending_order_is_refused() {
    let Some(store) = store("descending_order_is_refused") else {
        return;
    };
    let icons = table(&store, &prefix("vista_desc"), None);
    assert!(
        icons
            .clone()
            .with_order("key", SortDirection::Descending)
            .is_err()
    );
    assert!(icons.with_order("size", SortDirection::Ascending).is_err());
}

#[tokio::test]
async fn search_is_refused() {
    let Some(store) = store("search_is_refused") else {
        return;
    };
    assert!(
        table(&store, &prefix("vista_search"), None)
            .with_search("a")
            .is_err()
    );
}

#[tokio::test]
async fn filter_on_size_is_refused() {
    let Some(store) = store("filter_on_size_is_refused") else {
        return;
    };
    let icons = table(&store, &prefix("vista_size"), None);
    assert!(
        icons
            .clone()
            .with_condition("size", FilterOp::Eq, 1)
            .is_err()
    );
    assert!(
        icons
            .clone()
            .with_condition("size", FilterOp::Gt, 1)
            .is_err()
    );
    assert!(icons.with_condition("key", FilterOp::Like, "a").is_err());
}

#[tokio::test]
async fn key_prefix_filter() {
    let Some(store) = store("key_prefix_filter") else {
        return;
    };
    let root = prefix("vista_key_prefix");
    let objects = ["2024/x.jpg", "2024/y.jpg", "2025/z.jpg"];
    put_all(&store, &root, &objects).await;
    let icons = table(&store, &root, None);

    let in_2024 = icons
        .clone()
        .with_native_condition(KeyPrefix("2024/".into()).into())
        .unwrap();
    assert_eq!(
        keys(&in_2024.list_values().await.unwrap()),
        ["2024/x.jpg", "2024/y.jpg"]
    );
    // A row outside the prefix isn't in the set, even by key.
    assert!(in_2024.get_value("2025/z.jpg").await.unwrap().is_none());

    // Equality on `key` narrows to that one row.
    let one = icons
        .with_condition("key", FilterOp::Eq, "2025/z.jpg")
        .unwrap();
    assert_eq!(keys(&one.list_values().await.unwrap()), ["2025/z.jpg"]);

    delete_all(&store, &root, &objects).await;
}

#[tokio::test]
async fn delete_row_deletes_object() {
    let Some(store) = store("delete_row_deletes_object") else {
        return;
    };
    let root = prefix("vista_delete");
    put_all(&store, &root, &["a.jpg", "b.jpg"]).await;
    let icons = table(&store, &root, None);

    icons.delete("a.jpg").await.unwrap();
    assert!(store.head(&format!("{root}a.jpg")).await.unwrap().is_none());
    assert!(icons.delete("a//b").await.is_err(), "keys are checked");

    // A narrowed set deletes only inside itself.
    let only_a = icons
        .clone()
        .with_condition("key", FilterOp::Eq, "a.jpg")
        .unwrap();
    only_a.delete("b.jpg").await.unwrap();
    assert!(store.head(&format!("{root}b.jpg")).await.unwrap().is_some());

    delete_all(&store, &root, &["b.jpg"]).await;
}

#[tokio::test]
async fn insert_is_refused() {
    let Some(store) = store("insert_is_refused") else {
        return;
    };
    let icons = table(&store, &prefix("vista_insert"), None);
    let row: Record<CborValue> = [("size".to_string(), CborValue::Integer(1.into()))]
        .into_iter()
        .collect();
    assert!(icons.insert_value("a.jpg", &row).await.is_err());
}

#[tokio::test]
async fn update_is_refused() {
    let Some(store) = store("update_is_refused") else {
        return;
    };
    let icons = table(&store, &prefix("vista_update"), None);
    let row: Record<CborValue> = [("size".to_string(), CborValue::Integer(1.into()))]
        .into_iter()
        .collect();
    assert!(icons.replace_value("a.jpg", &row).await.is_err());
    assert!(icons.patch_value("a.jpg", &row).await.is_err());
}

#[tokio::test]
async fn windows_page_through_tokens() {
    let Some(store) = store("windows_page_through_tokens") else {
        return;
    };
    let root = prefix("vista_windows");
    let objects = ["e", "b", "d", "a", "c"];
    put_all(&store, &root, &objects).await;
    let icons = table(&store, &root, None);

    let mut seen = Vec::new();
    for offset in [0, 2, 4] {
        let page = icons.fetch_window(offset, 2).await.unwrap();
        seen.extend(page.rows.into_iter().map(|(id, _)| id));
    }
    assert_eq!(seen, ["a", "b", "c", "d", "e"]);
    // Out of order, and past the end.
    let page = icons.fetch_window(3, 10).await.unwrap();
    let ids: Vec<_> = page.rows.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["d", "e"]);
    assert!(icons.fetch_window(9, 2).await.unwrap().rows.is_empty());

    // The cursor walks the store's own tokens.
    let mut seen = Vec::new();
    let mut token = None;
    loop {
        let (page, next) = icons.fetch_cursor(token, 2).await.unwrap();
        seen.extend(page.rows.into_iter().map(|(id, _)| id));
        match next {
            Some(next) => token = Some(next),
            None => break,
        }
    }
    assert_eq!(seen, ["a", "b", "c", "d", "e"]);

    delete_all(&store, &root, &objects).await;
}

#[tokio::test]
async fn windows_see_objects_added_later() {
    let Some(store) = store("windows_see_objects_added_later") else {
        return;
    };
    let root = prefix("vista_added");
    let icons = table(&store, &root, None);
    let empty = icons.fetch_window(0, 2).await.unwrap();
    assert!(empty.rows.is_empty());
    assert_eq!(empty.total, Some(0));

    put_all(&store, &root, &["a", "b", "c"]).await;
    assert!(icons.fetch_window(4, 2).await.unwrap().rows.is_empty());
    put_all(&store, &root, &["d", "e", "f"]).await;

    let first = icons.fetch_window(0, 2).await.unwrap();
    let ids: Vec<_> = first.rows.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
    let past = icons.fetch_window(4, 2).await.unwrap();
    let ids: Vec<_> = past.rows.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["e", "f"]);

    delete_all(&store, &root, &["a", "b", "c", "d", "e", "f"]).await;
}

/// `with_query` keeps an `Unsupported` clause for the caller to evaluate
/// locally; an objects table refuses instead, so every one is an error.
#[tokio::test]
async fn query_refusals_are_errors_not_residuals() {
    let Some(store) = store("query_refusals_are_errors_not_residuals") else {
        return;
    };
    let icons = table(&store, &prefix("vista_query"), Some("https://x/icons"));
    let refused = [
        VistaQuery::new().with_condition(Condition::new("key", FilterOp::Like, "a")),
        VistaQuery::new().with_condition(Condition::new("key", FilterOp::Gt, "a")),
        VistaQuery::new().with_condition(Condition::new("size", FilterOp::Gte, 1)),
        VistaQuery::new().with_condition(Condition::new("url", FilterOp::Eq, "https://x/icons/a")),
        VistaQuery::new().with_condition(Condition::new("url", FilterOp::Like, "a")),
        VistaQuery::new().with_search("a"),
        VistaQuery::new().with_order("size", SortDirection::Ascending),
        VistaQuery::new().with_order("key", SortDirection::Descending),
    ];
    for query in refused {
        assert!(
            icons.clone().with_query(&query).is_err(),
            "{query:?} must be an error"
        );
    }
    let accepted = VistaQuery::new()
        .with_condition(Condition::new("key", FilterOp::Eq, "a"))
        .with_order("key", SortDirection::Ascending)
        .then_order("key", SortDirection::Ascending);
    let (_, residual) = icons.with_query(&accepted).unwrap();
    assert!(residual.is_empty());
}
