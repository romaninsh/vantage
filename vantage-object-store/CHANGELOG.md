# Changelog

## 0.2.1 — 2026-12-26
- Depends on vantage-aws 0.13.0.

## 0.2.0 — 2026-12-23
- Breaking: `presign_put` takes a fifth argument, `origin: Option<&str>`: the site whose page will send the upload. Pass `None` when no browser does.
- Fix: a browser couldn't upload to a link made under `Auth::Identity`: GCS answered without CORS headers. It adds them when `origin` is given. Links made with keys ignore it and depend on the bucket's CORS rule.

## 0.1.0 — 2026-12-12
- `ObjectStore` over one S3-compatible bucket (S3, MinIO, GCS XML API): `list` (continuation tokens, ascending key order), `head`, `get_to` (streamed), `put_from` (streamed, `UNSIGNED-PAYLOAD`; a reader shorter or longer than `size` fails before the last byte goes out, so no object is kept), `copy` (inside the bucket; with `cache_control` the copy gets it and keeps the type), `delete` (a missing object is fine) and `presign_put`.
- `StoreConfig { url, auth, region }`. The url names the bucket, path-style or virtual-hosted; `region: auto` reads it from an AWS host, `auto` for GCS, `us-east-1` otherwise. `Auth::Keys` signs with SigV4 (vantage-aws). `Auth::Identity` uses the environment's Google identity, from the metadata server or an `authorized_user` ADC file, and needs an https url on exactly `storage.googleapis.com` or `<bucket>.storage.googleapis.com`; a `service_account` file is refused. The url is read by the parser reqwest uses and every request is built from its parts, so a look-alike host can't receive the token; user info, a query or a fragment is refused, and a default port is dropped so the signed host matches the one sent.
- `presign_put(key, content_type, size, expires)` gives a link for exactly `size` bytes of `content_type`. With keys it is a SigV4 presigned PUT with both headers signed; under `Auth::Identity` it is a GCS resumable-upload session (`expires` isn't honoured: GCS keeps a session for a week).
- `check_key` refuses an empty key, one over 1024 bytes, a leading `/`, an empty, `.` or `..` segment, and control characters. Every call checks its keys and sends them percent-encoded.
- Errors carry the store's code and message, marked `not_found`, `forbidden`, `invalid_value` or `unavailable`; signatures, tokens and upload ids are hidden in urls.
- `ObjectStoreVistaFactory::build_from_spec_in(ObjectTableSpec, cx)` builds a bucket prefix as a Vista table: `key` (id, without the prefix), `size`, `content_type` (filled by a get, null in a list), `etag`, `modified`, and `url` (`public_url` + `/` + key) when the table has a `public_url`. It lists in ascending `key` order, narrows by equality on `key` (one `HEAD`) or by `KeyPrefix` (a native condition, sent as the list prefix), and reads windows and cursors over the store's continuation tokens; a window walks the listing from its start, so it always sees new objects. A row delete deletes the object. Inserts, updates and bulk delete are refused. Search, other orders and other filters are refused with a plain error, never `Unsupported`, so `with_query` can't hand them back for local evaluation; for that the table advertises `Search`, `FilterOps` and `Orderable` on every column, and refuses in the shell.
- `ObjectTable { store, prefix, public_url, cache_control }` with `full_key` and `url_of`, for actions over a table.
- Tests run against MinIO (`scripts/start.sh`, `scripts/ingress.sh`) with `OBJECT_STORE_TEST_URL`, `OBJECT_STORE_TEST_ACCESS_KEY` and `OBJECT_STORE_TEST_SECRET_KEY`, and against a GCS bucket with `OBJECT_STORE_GCS_BUCKET`.
