# vantage-object-store

One S3-compatible bucket for [Vantage](https://github.com/romaninsh/vantage): S3, MinIO or GCS.
A client for objects, and a bucket prefix as a read-and-delete Vista table.

## Connect

```rust
use vantage_object_store::{Auth, ObjectStore, StoreConfig};

let store = ObjectStore::new(StoreConfig {
    url: "http://localhost:9000/media".into(),
    auth: Auth::Keys { access_key, secret_key },
    region: "auto".into(),
})?;
```

`Auth::Identity` uses the environment's Google identity instead (metadata server, then
`gcloud auth application-default login`). It needs an `https://storage.googleapis.com/...` url.

## Objects

```rust
let meta = store.put_from("icons/a.jpg", file, size, PutOptions {
    content_type: "image/jpeg".into(),
    cache_control: None,
}).await?;
let meta = store.head("icons/a.jpg").await?;
store.get_to("icons/a.jpg", &mut out).await?;
store.copy("drafts/a.jpg", "icons/a.jpg", Some("public, max-age=31536000")).await?;
store.delete("drafts/a.jpg").await?;
let page = store.list("icons/", None, 1000).await?;
```

Every key passes `check_key`: no empty key, leading `/`, `.`/`..` or empty segment, or
control character.

## Browser uploads

```rust
let page = Some("https://app.example.com"); // the page's `Origin`; `None` without a browser
let link = store.presign_put("drafts/a.jpg", "image/jpeg", size, Duration::from_secs(600), page).await?;
```

The browser PUTs the file to `link.url` with `link.headers`. The link takes exactly `size`
bytes of that content type. Under `Auth::Identity` it is a GCS resumable-upload session, and
in a browser it works only on pages of the site given. Anything else that holds the link can use
it too. With keys, the bucket needs a CORS rule instead.

## Objects as a table

```rust
use vantage_object_store::{KeyPrefix, ObjectStoreVistaFactory, ObjectTableSpec};

let icons = ObjectStoreVistaFactory::new(store).build_from_spec_in(
    ObjectTableSpec {
        name: "icons".into(),
        prefix: "icons/".into(),
        public_url: Some("https://cdn.example.com/icons".into()),
        ..Default::default()
    },
    &BuildContext::default(),
)?;
let in_2024 = icons.with_native_condition(KeyPrefix("2024/".into()).into())?;
```

Columns: `key` (the id, without the prefix), `size`, `content_type` (filled by a get, empty in
a list), `etag`, `modified`, and `url` with a `public_url`.

The table lists in ascending key order, pages by the store's continuation tokens, and narrows by
`key` equality or `KeyPrefix`. A row delete deletes the object. Inserts, updates, other orders,
search and other filters are refused with an error.

## Tests

```sh
vantage-object-store/scripts/start.sh
vantage-object-store/scripts/ingress.sh
OBJECT_STORE_TEST_URL=http://localhost:9000/vantage-test \
OBJECT_STORE_TEST_ACCESS_KEY=vantage-local \
OBJECT_STORE_TEST_SECRET_KEY=vantage-local-secret \
cargo test -p vantage-object-store --all-features
OBJECT_STORE_GCS_BUCKET=my-test-bucket cargo test -p vantage-object-store --all-features --test gcs
```

Without the variables, the live tests skip and say so.
