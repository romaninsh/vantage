# Changelog

## 0.10.0 — 2026-12-26

- `type: duration` is a column type; it was refused as unknown. Cells can hold `2h45m`, `PT2H45M` or `02:45:00`, and conditions compare by length. A cell that isn't a duration fails the read and names its column.
- Fix: a condition value that can't be converted to the column's type is reported as an invalid value.

## 0.9.1 — 2026-11-26

- `build_from_spec_in(spec, cx)`: `lazy:` columns compile on the context's script host. Requires vantage-table 6.0.0.
- A spec column with `nested_path` (vantage-vista 3.2.0) fails the build: "column <name>: nested_path isn't supported by CSV". It used to be read as a plain column.

## 0.9.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<…>` (vantage-table 5). CSV still refuses
  inserts.
- Requires vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 0.8.0 — 2026-11-20

- Columns declared `date`, `time` and `timestamp` read in the carrier forms of
  `vantage_types::temporal` (`Tag(1004)`, `Tag(101, "16:01:00.000000")`,
  `Tag(0, "2026-11-19T16:01:00.000000Z")`), from any text form a file may hold (naive, `T` or a
  space, an offset, `HH:MM`). Before, they read as plain text. An empty cell reads as null; a
  cell that isn't its column's kind fails the read, naming the column and the cell.
- An `Eq` condition on those columns compares by value: `"2026-11-19 16:01:00"` finds
  `…T16:01:00Z`.
- Tests: CSV runs `contract::check_temporal` (the read probe; CSV takes no writes).

## 0.7.7 — 2026-11-16

- Requires vantage-table 4.0.0.

## 0.7.6 — 2026-11-11

- The vista factory accepts the YAML types `date`, `time`, `timestamp` and `bytes`. A CSV cell is
  text, so they read and write as text.

## 0.7.5 — 2026-10-31

Requires vantage-vista 2.6.0.

- Inside an `atomic` block the CSV vista writes directly and is reported as having no transactions.

## 0.7.4 — 2026-10-26

- Tests of one behaviour are folded into one test each (tables without columns, id columns, counts
  and windows under conditions, refused capabilities) and tests another test already covers are
  dropped: 83 tests become 76 with the same coverage. No API or behaviour change.

## 0.7.3 — 2026-10-25

- Tests whose assertions other tests already make are dropped. No API or behaviour change.

## 0.7.2 — 2026-10-18

- Requires vantage-table 3.0.0.
- `CsvVistaFactory::with_injector(TableInjector<Csv>)`: the injector runs on every table built
  from a spec, including reference targets.
- `in_values_condition` builds an `IN` over the listed values; `describe_condition` and
  `condition_column` are implemented.

## 0.7.1 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`, tests that covered nothing
  another test didn't are dropped, and public behaviour the docs promise but nothing tested gets a
  test. No API or behaviour change.

## 0.7.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0 and advertises `Window` and `Traverse`; there is no
  cursor and no write.
- A condition takes `Eq` on a declared column; any other operator is `unsupported(FilterOps)`, and
  an unknown column is an error.
- Join traversal is strict: the target must declare the join column.
- A dotted path into a declared column is refused as `Unimplemented`.
- `preview()` is `{query}`: `read <file>`, plus ` where <cond> and ..` for each applied condition.

### Other changes

- Vista 2.0 driver cleanup: builds against vantage-vista 2.0.0 and vantage-table 2.0.0.
- `fetch_window` reads the filtered file once, slices it and sets `total`.
- `get` picks the row from the set, so it honours the conditions.
- `AnyCsvType` implements `Display`.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.6.8 — 2026-10-07

- `ExprDataSource` builds on `vantage_expressions::execute_by_resolving` and `defer_execute`.

## 0.6.7 — 2026-10-04

- Parameters resolve through `vantage_expressions::resolve_param`.
- The vista factory uses the shared spec helpers.
- Depends on `vantage-expressions` 1.0.1, `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.6 — 2026-10-03

- Spec `lazy:` columns become Vista computed columns.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.5 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0.

## 0.6.4 — 2026-08-16

- `CsvTableShell` implements `preview_query`, naming the file that gets read and
  recording that conditions and ordering are applied in memory afterwards — they
  change nothing about what is read from disk.

## 0.6.3 — 2026-08-12

- **Bug fix:** `CsvTableShell::get_ref_target` resolves relations whose target
  constructor returns a typed table. It went through an entity-typed downcast
  that failed, so a reference field's list of eligible rows came back as an
  error.

## 0.6.2 — 2026-07-23

- `CsvTableShell` implements `get_ref_target`, wrapping the bare relation target
  through the factory like `get_ref`. Fixes the reference-dropdown
  (eligible-rows) path that returned `Unimplemented`.

## 0.6.1 — unreleased

- The CBOR bridge uses the shared `vantage-types` walker: tagged values render their
  payload instead of collapsing to `null` through the serde round-trip.

## 0.6.0 — unreleased

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.4 — 2026-06-13

- Searching a CSV table now returns an `Unsupported` error instead of silently matching every row.
  CSV has no query engine, so full-table search must be done in memory via the Lens/Diorama layer;
  pushing a search down to CSV is a no-op and previously leaked the whole table as if filtered.

## 0.5.3 — 2026-06-02

- Track `vantage-table`'s new `TableSource::Source` associated type (set to `String`; no
  user-visible change).

## 0.5.2 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.13 — 2026-05-18

- Tracks [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/)'s
  schema-on-source refactor. `CsvTableShell` now owns its
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html)
  and implements the new
  [`columns`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.columns)
  /
  [`references`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.references)
  /
  [`id_column`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.id_column)
  shell methods. `csv.vista_factory().from_table(...)` / `from_yaml(...)` surface unchanged.
- Pins `vantage-vista = "0.4.10"`.

## 0.4.12 — 2026-05-17

Compatibility with change in vantage-vista

## 0.4.11 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.10 — 2026-05-16

- `CsvTableShell` implements
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref)
  and `get_ref_kinds`: row-based reference traversal at the Vista layer. Builds the target table
  from `Reference::resolve_from_row`, re-wraps via `CsvVistaFactory::from_table`.
- `Csv::eq_value_condition` implemented via `CsvOperation::eq`.
- Pins `vantage-vista = "0.4.7"`, `vantage-table = "0.4.10"`.

## 0.4.9 — 2026-05-09

- Pins `vantage-types` to `>= 0.4.2`. The `AnyCsvType` `TerminalRender` impl returns `RichText` and
  needs the trait shape from `vantage-types 0.4.2`.

## 0.4.8 — 2026-05-04

- Implements
  [`TableShell::driver_name`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/trait.TableShell.html#method.driver_name)
  — `Vista::driver()` reports `"csv"` for tables wrapped through `csv.vista_factory()`.
- Bumps minimum [`vantage-vista`](https://docs.rs/vantage-vista/0.4.4/) requirement to 0.4.4.

## 0.4.7 — 2026-05-04

- `CsvVistaSource` is now
  [`CsvTableShell`](https://docs.rs/vantage-csv/0.4.7/vantage_csv/struct.CsvTableShell.html),
  tracking the
  [`vantage-vista 0.4.3`](https://docs.rs/vantage-vista/0.4.3/vantage_vista/trait.TableShell.html)
  trait rename. The factory's surface is unchanged — most users go through
  `csv.vista_factory().from_table(...)` or `from_yaml(...)` and never name the source struct.

## 0.4.6 — 2026-05-04

- `add_condition_eq` filtering is now translated into an `Expression<AnyCsvType>` and pushed onto
  the wrapped `Table` instead of evaluated on Vista's side. Same surface, but consistent with the
  new condition-delegation contract.
- Internal: the `vista` module is now a directory (`vista/{mod,factory,source,spec}.rs`) for parity
  with the other drivers — `pub use` surface unchanged.
- Bumps minimum [`vantage-vista`](https://docs.rs/vantage-vista/0.4.2/) requirement to 0.4.2
  (`add_eq_condition` trait method).

## 0.4.5 — 2026-05-03

- [`CsvVistaFactory::from_yaml`](https://docs.rs/vantage-csv/0.4.5/vantage_csv/struct.CsvVistaFactory.html#method.from_yaml)
  now works: parse a `*.vista.yaml` describing columns, flags, and a `csv: { path }` block, get back
  a `Vista`. Per-column `csv: { source: <header> }` overrides the source header when it differs from
  the spec name.
- New `read_csv_with_variants` internal path decouples reading from a typed `Table<E>`, used by the
  YAML loader.
- Bumps minimum [`vantage-vista`](https://docs.rs/vantage-vista/0.4.1/) requirement to 0.4.1 (uses
  the new `VistaSpec` / `flags` API).

## 0.4.4 — 2026-05-03

- New opt-in [`vista`](https://docs.rs/vantage-csv/0.4.4/vantage_csv/struct.CsvVistaFactory.html)
  feature: turn a typed `Table<Csv, E>` into a
  [`Vista`](https://docs.rs/vantage-vista/0.4.0/vantage_vista/struct.Vista.html) via
  `csv.vista_factory().from_table(table)` and read rows as `ciborium::Value` records through the
  universal data handle.
- Read-only by design — `list`, `get`, `get_some`, and `count` work (with `eq` filters); writes
  return a clear "CSV is a read-only data source" error and `VistaCapabilities` advertise
  `can_count: true` only.
- Existing `TableSource` / `AnyTable` paths are unchanged; the feature is off by default.

## 0.4.3 — 2026-04-25

- `From`/`Into<ciborium::Value>` impls on `AnyCsvType` so CSV tables can be wrapped via
  `AnyTable::from_table`. Round-trips via `serde_json::Value` (same lossy bits as the existing JSON
  bridge — binary, NaN, etc.).
- Pins `vantage-table = "0.4.4"` to keep the pair in lock-step.
