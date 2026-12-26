# Changelog

## 0.9.0 — 2026-12-26

- `type: duration` is a column type. A duration is written to the log as ISO text, `PT2H45M`, whichever form it was given in. A value that isn't one is refused with the column's name, and nothing is written.

## 0.8.1 — 2026-11-26

- `build_from_spec_in(spec, cx)`: `lazy:` columns compile on the context's script host. Requires vantage-table 6.0.0.
- A spec column with `nested_path` (vantage-vista 3.2.0) fails the build: "column <name>: nested_path isn't supported by log-writer".

## 0.8.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<…>` and the vista shell's `insert` returns
  `(String, Inserted<CborValue>)`. Both answer `Accepted`: the line is queued for the writer
  task, which appends it later and only logs a failed write. The queued line is no longer
  returned.
- Requires vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 0.7.7 — 2026-11-19

- Tests: tables declare the columns they write, and a vista insert with an undeclared key is
  refused (vantage-table 4.1) rather than written without it.

## 0.7.6 — 2026-11-16

- Requires vantage-table 4.0.0.

## 0.7.5 — 2026-11-11

- The vista factory accepts the YAML types `date`, `time`, `timestamp` and `bytes`, written as
  text.

## 0.7.4 — 2026-10-31

- Requires vantage-vista 2.6.0. Inside an `atomic` block the log-writer vista writes directly and
  is reported as having no transactions.

## 0.7.3 — 2026-10-26

- Three insert tests are folded into one (one JSON line per insert, in call order, through a
  clone too): 27 tests become 25 with the same coverage. No API or behaviour change.

## 0.7.2 — 2026-10-18

- Requires vantage-table 3.0.0 and vantage-vista 2.1.0.
- `describe_condition` and `condition_column` are implemented.
- The vista advertises `writes_reach_hooks` beside `insert`.

## 0.7.1 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`; comments trimmed. No API or
  behaviour change.

## 0.7.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0 and advertises `Insert` only.
- `list`, `get`, `count` and `fetch_window` refuse with `unsupported(Window)` and the reason
  "write-only sink"; `get_ref` refuses with `unsupported(Traverse)`.
- An `Eq` condition on a declared column is recorded but never evaluated, so a narrowed handle
  refuses inserts.
- A dotted path into a declared column is refused as `Unimplemented`.
- `preview()` is `{query, note}`; the driver name is `vista.driver_name()`.

### Other changes

- Vista 2.0 driver cleanup: builds against vantage-vista 2.0.0 and vantage-table 2.0.0.
- `insert(None)` takes the id from the record's id column, or a fresh ULID.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.6.5 — 2026-10-04

- The vista factory uses the shared spec helpers.
- Depends on `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.4 — 2026-10-03

- Spec `lazy:` columns become Vista computed columns.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.3 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0.

## 0.6.2 — 2026-08-16

- `LogWriterTableShell` implements `preview_query`, stating plainly that a
  write-only sink refuses every read and so has no read query to preview.

## 0.6.1 — unreleased

- CBOR↔JSON at the insert boundary uses the shared `vantage-types` walker; tagged
  values no longer collapse to `null`.

## 0.6.0 — unreleased

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.3 — 2026-06-02

- Track `vantage-table`'s new `TableSource::Source` associated type (set to `String`; no
  user-visible change).

## 0.5.2 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.2 — 2026-05-18

- Tracks [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/)'s
  schema-on-source refactor. `LogWriterTableShell` now owns its
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html)
  and implements the new `columns` / `references` / `id_column` shell methods.
  `writer.vista_factory().from_table(...)` / `from_yaml(...)` surface unchanged.
- Pins `vantage-vista = "0.4.10"`.

## 0.4.1 — 2026-05-15

Compatibility with change in vantage-vista

## 0.4.0 — 2026-05-04

- Initial release. New
  [`LogWriter`](https://docs.rs/vantage-log-writer/0.4.0/vantage_log_writer/struct.LogWriter.html)
  data source: append-only JSONL files, one per table at `{base_dir}/{table_name}.jsonl`. Inserts
  are queued onto a background tokio task so callers see channel-send latency, not disk latency.
- Read methods (`list`, `get`, `count`, …) return
  [`ErrorKind::Unsupported`](https://docs.rs/vantage-core/0.4.1/vantage_core/enum.ErrorKind.html) —
  this is intentional. Pair a `LogWriter` table with a separate read-side store (Surreal, redb, …)
  when you need queries.
- Fields not declared as columns on the `Table` are dropped on insert. Records are projected onto
  the column set, and an id column is filled from the record (string or number) or generated as a
  [ULID](https://github.com/ulid/spec) when absent. The id column name defaults to `"id"` and can be
  overridden via `LogWriter::with_id_column`.
- Opt-in [`vista`](https://docs.rs/vantage-log-writer/0.4.0/vantage_log_writer/vista/index.html)
  feature: turn a typed `Table<LogWriter, E>` into a
  [`Vista`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/struct.Vista.html) via
  `writer.vista_factory().from_table(table)`, or build one from YAML via `from_yaml(...)`.
  Capabilities advertise `can_insert: true` only.
- YAML specs accept an optional `log_writer.filename` block to override the file stem when the
  spec's `name` differs from the on-disk filename.
