# Changelog

## 2.0.2 — 2026-11-28

- The errors `invariants::conform` and `invariants::validate` raise for a value outside the set carry an `outside_set` context, empty here because the set's table is unknown at this layer; the table layers that call them fill in its name.

## 2.0.1 — 2026-11-23

- `insert_return_id_value` documents that a table whose id is an expression is retry-safe.

## 2.0.0 — 2026-11-22

- **Breaking:** `WritableValueSet::insert_value` returns `Inserted<V>` instead of `Record<V>`.
  Use `.into_record()` (or `.record()`) for the stored row; it is `None` for `Accepted`.
  Implementors return `Inserted::Created(row)` or `Inserted::Existed(row)`.
- `Inserted<V>` (in the prelude) says what an insert did: `Created` with the row as stored,
  `Existed` with the stored row when the id was already in the set (nothing written), or
  `Accepted` when the backend confirms later or never (queue, webhook, batched API).
  `is_confirmed()` is `false` only for `Accepted`.
- `WritableDataSet::insert` still returns the entity; on `Accepted` it is the entity as given.
- `contract::check_unnarrowed` and `check_insert` require `Existed` for an id already stored.
- `ImTable` reports `Created` and `Existed`.

## 1.3.1 — 2026-11-20

- Drops the unused `anyhow` dependency.

## 1.3.0 — 2026-11-19

- `contract::check_list_condition`: writes through a set narrowed by a list (`parent IN ("p1",
  "p3")`, as a list-valued access rule narrows a table) stay in the list. An insert outside the
  list or naming no listed value, and a replace or patch that moves a row out, are Conflicts.

## 1.2.2 — 2026-11-19

- Docs: `replace_value` writes only the row with its id; a clash on another UNIQUE column is a
  duplicate-key error. The old text said fields left out of the record are removed, which no SQL
  backend does.

## 1.2.1 — 2026-11-16

- Drops the unused `thiserror` dependency.

## 1.2.0 — 2026-11-11

- `contract::check_round_trip(set, id)` (feature `contract`): reads a stored row and writes it
  back unchanged, by replace and then by patch, and asserts every column still equals and the
  column count is the same. A driver that types values on write calls it on its own tables.

## 1.1.3 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`; module docs added. No API or
  behaviour change.

## 1.1.2 — 2026-10-14

- `ImTable` is `Clone` without requiring `E: Clone`.

## 1.1.1 — 2026-10-07

- `ImTable` and `MockCsv` errors carry details as context keys; a missing record or file is marked not-found.

## 1.1.0 — 2026-10-05

- The write contract is written out on `WritableValueSet`/`WritableDataSet`: idempotent and confined to the set.
- `invariants::{conform, validate}`: the four-way invariant rule, shared by every layer.
- Feature `contract`: `contract::check_*` helpers every writable backend runs.
- `ImTable::patch_value` of a missing row is `NotFound`.

## 1.0.0 — 2026-10-03

- Stable release. The API hasn't changed since 2026-08-09 (8 weeks); no code changes.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0.

## 0.6.3 — 2026-08-09

- `WritableDataSet::patch_changed(id, before, after)` writes only the
  fields that differ between two entity values. This is the
  read-modify-write most business logic wants, and it needs the caller
  to name no fields by hand — the struct stays the one place they are
  declared. Prefer it over `replace` whenever the entity came from a
  read. Available where the set is also a `WritableValueSet`.

## 0.6.2 — 2026-06-25

- `ActiveEntity::data()` / `ActiveEntity::dataset()` and `ActiveRecord::dataset()` accessors, so
  extension traits (e.g. `Table`-level relationship traversal) can reach the entity/record and its
  originating dataset.

## 0.6.1 — 2026-06-17

- Internal dependency realignment for the coordinated 0.6 release; no public API changes.

## 0.6.0 — 2026-06-10

- `ImTable` now supports mutability: `insert`, `update`, and `delete` operations through
  `WritableDataSet`/`WritableValueSet` trait implementations, replacing the previous read-only
  clone-on-every-op model.
- `ImDataSource` read-modify-write race fixed — concurrent updates are no longer silently lost.
- Eliminated full-table clone on every operation; writes now acquire a write lock and apply changes
  in-place.
- Added `DatasetInsertable`, `DatasetReadable`, `DatasetWritable`, `ValuesetInsertable`,
  `ValuesetReadable`, `ValuesetWritable` trait impls for `ImTable`.

## 0.5.2 — 2026-05-31

- `ImTable::seed` synchronously replaces a table's rows from a known collection, without the async
  insert path — backing the in-memory sub-Vistas used by contained relations.

## 0.5.1 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- [`ImDataSource`](https://docs.rs/vantage-dataset/0.5.0/vantage_dataset/im/struct.ImDataSource.html)
  and [`ImTable`](https://docs.rs/vantage-dataset/0.5.0/vantage_dataset/im/struct.ImTable.html) are
  now generic over the wire value type `V`. The default stays `serde_json::Value`, so existing call
  sites compile unchanged. The entity-typed
  [`ReadableDataSet`](https://docs.rs/vantage-dataset/0.5.0/vantage_dataset/traits/trait.ReadableDataSet.html)
  / `WritableDataSet` / `InsertableDataSet` impls are only available for `V = serde_json::Value`
  because they round-trip records through `serde_json` for `try_from_record`; the value-typed
  valueset impls now work for any `V` with `Clone + Send + Sync + 'static`. Drivers that want a
  CBOR-typed in-memory store can use `ImDataSource::<CborValue>::new()` directly without bringing
  serde_json into their value path.
- Bumped to the 0.5 line to track the workspace's `AnyTable` decommission cycle.

## 0.4.3 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.2 — 2026-04-19

- `Operation::is_null()` / `is_not_null()` on the generic trait — SQL backends render `{} IS NULL` /
  `{} IS NOT NULL`; Mongo gets `{ field: null }` / `{ field: { $ne: null } }`.
- `ActiveEntity::reload()` — refetches by stored id; errors if the row was deleted externally.
- `ActiveEntity::delete()` — deletes by stored id.
- `ReadableDataSet::get(id)` and `ReadableValueSet::get_value` now return `Result<Option<E>>` /
  `Result<Option<Record>>` instead of `Err("no row found")` on miss.
