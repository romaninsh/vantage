//! Live tests against Google Cloud Storage with `auth: identity`: the
//! metadata server, or Application Default Credentials
//! (`gcloud auth application-default login`).
//!
//! ```text
//! export OBJECT_STORE_GCS_BUCKET=<a bucket the identity can write>
//! ```
//!
//! Each test skips, saying so, when `OBJECT_STORE_GCS_BUCKET` is unset.

mod common;

use std::time::Duration;

use common::{encode, pattern, prefix};
use vantage_object_store::__test_support::default_token_source;
use vantage_object_store::{Auth, ObjectStore, StoreConfig};

struct Env {
    store: ObjectStore,
    bucket: String,
}

fn env(test: &str) -> Option<Env> {
    let Ok(bucket) = std::env::var("OBJECT_STORE_GCS_BUCKET") else {
        eprintln!("{test}: skipped, OBJECT_STORE_GCS_BUCKET is unset");
        return None;
    };
    let store = ObjectStore::new(StoreConfig {
        url: format!("https://storage.googleapis.com/{bucket}"),
        auth: Auth::Identity,
        region: "auto".into(),
    })
    .unwrap();
    Some(Env { store, bucket })
}

#[tokio::test]
async fn gcs_put_head_get_delete() {
    if let Some(env) = env("gcs_put_head_get_delete") {
        common::put_head_get_delete(&env.store).await;
    }
}

#[tokio::test]
async fn gcs_list_pages_in_key_order() {
    if let Some(env) = env("gcs_list_pages_in_key_order") {
        common::list_pages_in_key_order(&env.store).await;
    }
}

#[tokio::test]
async fn gcs_copy_then_delete_source() {
    let Some(env) = env("gcs_copy_then_delete_source") else {
        return;
    };
    // Read the copy with a bearer token of the same identity.
    let tokens = default_token_source().unwrap();
    let fetch = async |key: &str| {
        let token = tokens.token().await.unwrap();
        let resp = reqwest::Client::new()
            .get(format!(
                "https://storage.googleapis.com/{}/{}",
                env.bucket,
                encode(key)
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert!(resp.status().is_success(), "{}", resp.status());
        let cc = resp.headers()["cache-control"]
            .to_str()
            .unwrap()
            .to_string();
        (cc, resp.bytes().await.unwrap().to_vec())
    };
    common::copy_then_delete_source(&env.store, fetch).await;
}

/// Task 1's question for GCS: is a resumable session started with a
/// declared length and type held to them?
#[tokio::test]
async fn gcs_presigned_put_works_and_is_exact() {
    let Some(env) = env("gcs_presigned_put_works_and_is_exact") else {
        return;
    };
    let key = format!(
        "{}my icon+1.png",
        prefix("gcs_presigned_put_works_and_is_exact")
    );
    let http = reqwest::Client::new();
    let link = |_: ()| {
        env.store
            .presign_put(&key, "image/png", 100, Duration::from_secs(600), None)
    };

    // One byte longer, on a session of its own.
    let session = link(()).await.unwrap();
    assert_eq!(session.method, "PUT");
    let longer = http
        .put(&session.url)
        .header("Content-Type", "image/png")
        .body(pattern(101))
        .send()
        .await
        .unwrap();
    assert_eq!(longer.status().as_u16(), 400, "a longer body is refused");
    assert!(
        longer
            .text()
            .await
            .unwrap()
            .contains("There should have been 100 byte(s)")
    );
    assert!(env.store.head(&key).await.unwrap().is_none());

    // The right length, another type, on a session of its own. GCS takes
    // the upload but keeps the type the session was started with, so the
    // object can't be served as anything but what was declared.
    let session = link(()).await.unwrap();
    let retyped = http
        .put(&session.url)
        .header("Content-Type", "text/html")
        .header("Content-Length", "100")
        .body(pattern(100))
        .send()
        .await
        .unwrap();
    assert!(retyped.status().is_success(), "{}", retyped.status());
    let head = env.store.head(&key).await.unwrap().expect("accepted");
    assert_eq!(head.content_type.as_deref(), Some("image/png"));
    env.store.delete(&key).await.unwrap();

    // As declared.
    let session = link(()).await.unwrap();
    let mut req = http.put(&session.url).body(pattern(100));
    for (name, value) in &session.headers {
        req = req.header(name, value);
    }
    let ok = req.send().await.unwrap();
    assert!(ok.status().is_success(), "{}", ok.status());
    let head = env.store.head(&key).await.unwrap().expect("uploaded");
    assert_eq!(head.size, 100);
    assert_eq!(head.content_type.as_deref(), Some("image/png"));

    env.store.delete(&key).await.unwrap();
}

/// A page may send the PUT only if GCS answers it with CORS headers.
#[tokio::test]
async fn gcs_presigned_put_answers_the_page_it_was_made_for() {
    let Some(env) = env("gcs_presigned_put_answers_the_page_it_was_made_for") else {
        return;
    };
    let key = format!("{}page.png", prefix("gcs_presigned_put_answers_the_page"));
    let page = "https://app.example.com";
    let expires = Duration::from_secs(600);
    let link = env
        .store
        .presign_put(&key, "image/png", 100, expires, Some(page))
        .await
        .unwrap();
    let put = reqwest::Client::new()
        .put(&link.url)
        .header("Origin", page)
        .header("Content-Type", "image/png")
        .body(pattern(100))
        .send()
        .await
        .unwrap();
    assert!(put.status().is_success(), "{}", put.status());
    let allowed = put.headers().get("access-control-allow-origin");
    assert_eq!(allowed.and_then(|v| v.to_str().ok()), Some(page));
    env.store.delete(&key).await.unwrap();
}

/// 4 MB, not MinIO's 64 MB: the upload goes over the internet and each
/// test has 5 s. Still 64 reads of 64 KiB, held to under 1 MB of heap.
#[tokio::test]
async fn gcs_put_streams() {
    if let Some(env) = env("gcs_put_streams") {
        common::put_streams(&env.store, 4 * 1024 * 1024).await;
    }
}

#[tokio::test]
async fn gcs_put_rejects_a_longer_reader() {
    if let Some(env) = env("gcs_put_rejects_a_longer_reader") {
        common::put_rejects_a_longer_reader(&env.store).await;
    }
}

#[tokio::test]
async fn gcs_put_rejects_a_shorter_reader() {
    if let Some(env) = env("gcs_put_rejects_a_shorter_reader") {
        common::put_rejects_a_shorter_reader(&env.store).await;
    }
}
