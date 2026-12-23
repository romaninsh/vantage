//! Live tests against an S3-compatible store, MinIO locally:
//!
//! ```text
//! vantage-object-store/scripts/start.sh && vantage-object-store/scripts/ingress.sh
//! export OBJECT_STORE_TEST_URL=http://localhost:9000/vantage-test
//! export OBJECT_STORE_TEST_ACCESS_KEY=... OBJECT_STORE_TEST_SECRET_KEY=...
//! ```
//!
//! Each test skips, saying so, when `OBJECT_STORE_TEST_URL` is unset.

mod common;

use std::time::{Duration, SystemTime};

use common::{encode, pattern, prefix};
use vantage_aws::sign::presign_v4;
use vantage_object_store::{Auth, ObjectStore, StoreConfig};

struct Env {
    store: ObjectStore,
    url: String,
    access_key: String,
    secret_key: String,
}

fn env(test: &str) -> Option<Env> {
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
    let store = ObjectStore::new(StoreConfig {
        url: url.clone(),
        auth: Auth::Keys {
            access_key: access_key.clone(),
            secret_key: secret_key.clone(),
        },
        region: "auto".into(),
    })
    .unwrap();
    Some(Env {
        store,
        url,
        access_key,
        secret_key,
    })
}

#[tokio::test]
async fn put_head_get_delete() {
    if let Some(env) = env("put_head_get_delete") {
        common::put_head_get_delete(&env.store).await;
    }
}

#[tokio::test]
async fn list_pages_in_key_order() {
    if let Some(env) = env("list_pages_in_key_order") {
        common::list_pages_in_key_order(&env.store).await;
    }
}

#[tokio::test]
async fn copy_then_delete_source() {
    let Some(env) = env("copy_then_delete_source") else {
        return;
    };
    // Read the copy through a presigned GET.
    let fetch = async |key: &str| {
        let host = env
            .url
            .split_once("://")
            .unwrap()
            .1
            .split('/')
            .next()
            .unwrap();
        let url = presign_v4(
            &env.access_key,
            &env.secret_key,
            None,
            "us-east-1",
            "s3",
            "GET",
            &format!("{}/{}", env.url, encode(key)),
            &[("host".to_string(), host.to_string())],
            60,
            SystemTime::now(),
        )
        .unwrap();
        let resp = reqwest::get(&url).await.unwrap();
        assert!(resp.status().is_success(), "{}", resp.status());
        let cc = resp.headers()["cache-control"]
            .to_str()
            .unwrap()
            .to_string();
        (cc, resp.bytes().await.unwrap().to_vec())
    };
    common::copy_then_delete_source(&env.store, fetch).await;
}

/// Task 1's question: is a presigned PUT held to the signed length and type?
#[tokio::test]
async fn presigned_put_works_and_is_exact() {
    let Some(env) = env("presigned_put_works_and_is_exact") else {
        return;
    };
    let key = format!(
        "{}my icon+1.png",
        prefix("presigned_put_works_and_is_exact")
    );
    let body = pattern(100);
    let link = env
        .store
        .presign_put(&key, "image/png", 100, Duration::from_secs(600), None)
        .await
        .unwrap();
    assert_eq!(link.method, "PUT");
    let http = reqwest::Client::new();

    // One byte longer, with the real length declared.
    let longer = http
        .put(&link.url)
        .header("Content-Type", "image/png")
        .body(pattern(101))
        .send()
        .await
        .unwrap();
    assert_eq!(longer.status().as_u16(), 403, "a longer body is refused");
    assert!(
        longer
            .text()
            .await
            .unwrap()
            .contains("<Code>SignatureDoesNotMatch</Code>")
    );
    assert!(env.store.head(&key).await.unwrap().is_none());

    // The right length, another type.
    let retyped = http
        .put(&link.url)
        .header("Content-Type", "text/html")
        .header("Content-Length", "100")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(retyped.status().as_u16(), 403, "another type is refused");
    assert!(
        retyped
            .text()
            .await
            .unwrap()
            .contains("<Code>SignatureDoesNotMatch</Code>")
    );
    assert!(env.store.head(&key).await.unwrap().is_none());

    // As signed.
    let mut req = http.put(&link.url).body(body.clone());
    for (name, value) in &link.headers {
        req = req.header(name, value);
    }
    let ok = req.send().await.unwrap();
    assert!(ok.status().is_success(), "{}", ok.status());
    let head = env.store.head(&key).await.unwrap().expect("uploaded");
    assert_eq!(head.size, 100);
    assert_eq!(head.content_type.as_deref(), Some("image/png"));

    env.store.delete(&key).await.unwrap();
}

#[tokio::test]
async fn put_streams() {
    if let Some(env) = env("put_streams") {
        common::put_streams(&env.store, 64 * 1024 * 1024).await;
    }
}

#[tokio::test]
async fn put_rejects_a_longer_reader() {
    if let Some(env) = env("put_rejects_a_longer_reader") {
        common::put_rejects_a_longer_reader(&env.store).await;
    }
}

#[tokio::test]
async fn put_rejects_a_shorter_reader() {
    if let Some(env) = env("put_rejects_a_shorter_reader") {
        common::put_rejects_a_shorter_reader(&env.store).await;
    }
}
