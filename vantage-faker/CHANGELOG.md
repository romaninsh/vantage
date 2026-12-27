# Changelog

## 4.3.0 — 2026-12-26
- A `duration` column gets generated values: whole minutes, under a day. The column's type decides before its name does.
- A duration column's value list and weights take text such as `90m`.
- In a simulation script, `sleep` and `wall_in` take a `Duration`, such as `sleep(minutes(5))`, as well as what they took before.

## 4.2.0 — 2026-11-23
- `json` columns get a short list of small ids; a picked `json` value is parsed.

## 4.1.0 — 2026-11-22

- A shaped source can make writes misbehave, so an app's handling of failed writes can be shown
  and tested: `LatencyModel::write` delays every write; `FaultSchedule::write_error_rate` fails
  writes before they are stored, `lost_reply_rate` fails them after they are stored, `queue`
  answers inserts `Inserted::Accepted` and stores them later, and `refuse` (a `WriteRefusal`)
  refuses every write as a conflict, an invalid value or forbidden.
- The `offline` schedule now applies to writes too. `error_rate` still applies to reads only.

## 4.0.0 — 2026-11-22

- **Breaking:** requires vantage-memory 5 and vantage-vista 3. The shaped shell's `insert`
  returns `(String, Inserted<CborValue>)`; use `.into_record()` for the row.
- A shaped source's scheduled outage and injected request faults fail `Unavailable`, so retry
  logic can be exercised against them.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0.

## 3.0.0 — 2026-11-14

- **Breaking:** requires vantage-memory 4. The public API exposes vantage-memory types, so a
  caller on vantage-memory 3 has to move to 4 with it. A sim's `table(name)` is built by
  `MemoryVistaFactory`.
- Requires vantage-vista 2.11.0. A shaped faker vista forwards `add_order`, so chained Rhai
  `.sort()` calls add columns here too (gated by the shape's `Order` capability).

## 2.0.2 — 2026-10-31

- Requires vantage-vista 2.6.0 and vantage-memory 3.1.0. Inside an `atomic` block the faker vista
  writes directly and is reported as having no transactions.

## 2.0.1 — 2026-10-18

- Requires vantage-memory 3.0.0.

## 2.0.0 — 2026-10-14

### Breaking changes

- `ShapedShell` implements `TableShell` 2.0: `fetch_page` and `set_page_size` are gone.
- `BackendShape.capabilities` is a set of `Capability` values; the `can_*` flags, `can_count`
  included, are gone.
- `BackendShape.page_size` caps the rows of one `fetch_cursor` page.
- `fetch_cursor` with a limit of 0 is an error.
- `ShapedShell::get_ref` is `unsupported(Traverse)`; it was `Unimplemented`.
- Sim scripts use vista's 2.0 rhai verbs: a record draft's `save()` is `flash()`.
- A sim statement that narrows a table handle and drops it is refused by `SimDef::validate`, so
  by `start()` and config loading: "Sim script drops a narrowed table handle". Chain the calls or
  assign the handle.
- A sim's `table(name)` for a table the store doesn't hold is `is_not_found()`.
- A sim's `columns()` gives `type: ()` for columns declared through `SimEngineBuilder::columns`;
  the faker type stays a hint for `fake_row()`.
- `SimStats.writes` counts the store's writes that changed a row since `start()`, the app's own
  included; a `patch` or `replace` that leaves the row as it was no longer counts.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is.

### Other changes

- A shape grants nothing its inner shell lacks.
- The leading window, `fetch_window(0, n)`, is answered whatever the shape lists.
- Upsert on a shape needs only the `Update` capability.
- A clone of a shaped vista keeps its search toll.
- The ShapedShell preview note no longer names the driver: the shell forwards the wrapped
  shell's query and note.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 1.2.0 — 2026-10-07

- **Breaking:** `TableSpec.count` is `Option<usize>`. Unset now resolves to the dataset's `count`, then 20, where it used to mean 0 rows; write `count: 0` for an empty table.
- `DatasetSpec.count` sets the default row count for every table without its own.
- `DatasetSpec::max_rows()` / `DatasetGen::max_rows()` give the most rows generation creates, following its fan-out rules.
- `DatasetSpec::table_count(name)` and `config::DEFAULT_COUNT`.
- `relational::max_relational_rows`.
- `shape/shell.rs` split into focused modules.

## 1.1.2 — 2026-10-07

- A sim inserting an id that already exists leaves the stored row as it was instead of failing (vantage-memory 1.2.0 write contract).
- `SimStats::writes` counts only writes that changed the store; a repeated delete or an insert of an existing id doesn't count.
- Shapes pass the wrapped shell's `can_confine_writes` through.
- A sim `insert(#{…})` without an id gets a UUIDv7 instead of the memory store's counter id
  (vantage-vista 1.2.0), so a retried insert doesn't duplicate the row. A sim table with a numeric
  id column must pass ids explicitly.

## 1.1.1 — 2026-10-07

- Builds against the bumped vantage crates (edition 2024 workspace).

## 1.1.0 — 2026-10-04

- `SimEngine::spawn(name, args)` starts a sim from outside the engine.

## 1.0.5 — 2026-10-04

- `ShapedShell`'s `TableShell` impl moved to `shape/shell.rs`.

- Sim `fake_row()` generates like seeding: string cells take the table's `weirdness`, and
  even-spread dates and trees scale to its `count`. `SimEngineBuilder::fake_rows(table, count,
  weirdness)`; `DatasetSpec::sim_builder` sets it from each table.
- `ShapedShell` forwards contained relations, raw conditions and Rhai hooks to the wrapped shell,
  and operator conditions when the shape lists `can_filter_operators`.
- Depends on `vantage-vista` 1.1.1.

## 1.0.4 — 2026-10-04

- The column-name guess matches whole words (split on `_`, `-`, `.`, camelCase): `hostname`,
  `filename` and `hotel` no longer get names or phone numbers.
- Type-fallback `date` / `datetime` / `timestamp` values fall in the 90 days before the
  generator's `now`, not January 2026.
- `config` is always built; the `serde` feature is now a no-op.

## 1.0.3 — 2026-10-04

- Depends on `vantage-vista` 1.1.0, `vantage-memory` 1.1.0. Sim scripts get `count()` respecting
  `limit(n)`, and `import_from` skips ids the target already holds.

## 1.0.2 — 2026-10-03

- `builtin:pulse` keeps integer values integers when the baseline is an integer.

## 1.0.1 — 2026-10-03

- The 1.0.0 on crates.io was published from an earlier branch state, built on the 0.6 crates. This
  release is the 1.0 described below, on vantage-core 1.0.0.
- Storage is `vantage-memory`: `DatasetGen` / `TableGen` seed `MemoryTable`s in reference order,
  quietly and reproducibly.
- Removed `FakerTable`, `FakerCtx`, `FakerHandle`, `FakerEffect`, flights, `PulseSim`,
  `LiveFolderSim` and `RhaiEffect`.
- `SimEngine` runs over a `MemoryStore` (`SimEngine::builder().store(..)`).
- Sim data verbs are vantage-vista's `DataVocab` over the store: `table()` (the def's table) or
  `table(name)`, then `where`/`sort`/`limit`/`ref` and `get`/`list`/`count`/`ids`/`insert`/
  `upsert`/`patch`/`delete`/`import_from`. The free functions `insert`, `upsert`, `patch`, `set`,
  `delete`, `get`, `ids`, `count`, `find` and `row` are removed.
- `insert` stores the map as given and errors on an existing id.
- Warm start ends with one `Reset` per written table.
- Sim ops budget: 5M per stretch between sleeps by default, per def via `ops`.
- Feature `rhai` renamed to `sim`.
- Feature `serde` adds `config::{DatasetSpec, TableSpec, SimSpec}` and `DatasetSpec::sim_builder`.
- Errors are `vantage_core::Result`.
- `weirdness` and `extra_fields` moved from `BackendShape` to `TableGen` / `TableSpec`.
- `FakerColumn.flags` removed.
- `SimEngine::stats` reports live sims and spawned, ended, errored and write totals.
- `sims:` scripts can name a built-in: `script: "builtin:fifo"` (`fifo`, `pulse`, `flight`, `folder_tree`).
- `SimEngineBuilder::columns` declares a table's columns for the new `fake_row()` sim verb (`table().fake_row()`).
- `ShapedShell` passes `watch` through to the shell it wraps.
- `SimEngineBuilder::on_sim_error` reports every failing sim's def name and error message.
- `builtin:fifo` and `builtin:flight` write their row with `upsert`, so they work with any id column name.
- `builtin:fifo`'s tie-break id is fixed-width, so arrivals in the same millisecond still sort newest first.
- `builtin:pulse` writes its feed row with `upsert`, and rejects an empty `keys` or a zero `baseline` at start.
- `builtin:folder_tree` coerces `bytes_per_request` to whole bytes.
- `fake_row()`'s sequence counter and positional-generator memo are shared per table across a def's sims; even-spread `date` wraps past `DEFAULT_ROWS` calls instead of pinning at `to`.
- `DatasetSpec::sim_defs` names the sim and the key in a bad `warm:` duration error.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-vista` 1.0.0, `vantage-memory` 1.0.0, `vantage-rhai` 1.0.0.

## 0.7.1 — 2026-09-29

- Flights default to `fleet: 200`, `board: 10`, `time_scale: 10` and a long-haul route mix.
- Flights gain `Takeoff` and `Landing` phases, 5 sim minutes each.
- Flight timestamps are wall-clock; `flight_time` and `flight_time_min` hold the sim duration.
- `SimEngine` / `SimDef` (`rhai` feature): linear Rhai sim scripts, one thread each, with
  spawners (`burst`, `rate_per_min`, `max`), per-def clocks and warm start.
- Sim scripts get data, spawn, random, time and geo verbs; examples in `examples/sims/`.
- `FakerTable::ctx` / `FakerHandle::ctx` expose the store handle.
- `geo` module: great-circle distance, bearing and interpolation.
- `FakerCtx::set_quiet` is public in every feature set; `FakerCtx::invalidate` broadcasts
  `Invalidated`, even while quiet.
- `FakerHandle::vista` opens a new master `Vista` over the same store.
- `SimEngineBuilder::on_warm_progress` reports warm-start progress per window.
- `tree` generator takes `min_depth`, so branches end at levels between it and `depth`.

## 0.7.0 — 2026-09-28

- `FakerColumn` gains `generator: Option<ColumnGen>` (breaking for struct literals; use
  `FakerColumn::new` or `..Default::default()`).
- `ColumnGen`: `pick`, `range`, `date`, `sentence`, `pattern`, `walk` and `tree` generators,
  deserializable from a single-key map.
- `ValueGen::record_at` generates row `seq`; `with_rows`, `with_now`, `from_seed`.
- `relational_rows`, `Reference`, `FanOut` and `seed_id` for static relational tables with
  per-parent fan-out.
- `ColumnGen::validate`, `FanOut::validate` and `check_plan` report bad generator and fan-out
  config at load time.
- `ColumnGen::validate` rejects non-finite range/walk bounds and pick weights; generation no
  longer panics on them even unvalidated.
- `FlightsEffect` / `FlightsConfig`: a live fleet of flights taking off, flying and landing.
- `FakerCtx` exposes `columns`, `id_column`, `values` and `put_record`.

## 0.6.16 — 2026-09-16

- Depends on `vantage-diorama` 0.13.

## 0.6.15 — 2026-09-05

- The `rhai` effect compiles its mutation script **once**, when the effect
  starts, and runs the compiled script per tick on a bounded `vantage-rhai`
  host — before, a fresh engine was built on every tick, up to 50 Hz. A
  script that does not parse now fails at start instead of on every tick.
- `FakerVocab(Arc<FakerCtx>)` carries the verbs as a `Vocab`.

## 0.6.14 — 2026-08-16

- The shaped and live-folder shells implement `preview_query`. Shaping forwards
  to the shell it wraps, since latency and injected faults do not change the
  query; the live-folder shells report the local path they read.

## 0.6.13 — 2026-07-30

- **A faker table can now be ordered.** `build` and `build_shaped` seeded the
  store but never registered the columns as `VistaMetadata`, so the shell
  reported none and `Vista::add_order` failed every sort with "Unknown column"
  — on a shape that advertised `order`. Because the failure was instant and the
  rows never landed, each viewport movement re-requested them, which presented
  as a hung window. Generated columns are now declared, orderable and
  searchable, carrying through the `id`/`title`/`searchable` flags they were
  given.
- Track vantage-diorama 0.12.

## 0.6.12 — 2026-07-30

- Track vantage-diorama 0.11. No behavior changes here.

## 0.6.11 — 2026-07-30

- **`BackendShape` / `ShapedShell`** — one struct is a whole backend
  personality: advertised `capabilities` (anything unadvertised refuses as
  unsupported), `page_size`, per-operation-class latency (`list`/`get`/
  `window`/`count`, plus `search_extra` while a filter is active), a
  `FaultSchedule` (`error_rate`, scheduled `offline` windows, `cursor_expiry`,
  `total_lie`, `boundary_skew`), undeclared fat `extra_fields`, `weirdness`
  (a share of string cells drawn from an anomaly pool), and a `seed` for
  deterministic replay. `FakerTable::build_shaped` reads the same store
  through the shaped shell.
- **`RhaiEffect`** (feature `rhai`) — a scripted mutation loop: seeds `count`
  rows, then evaluates a Rhai script every `interval` with mutation verbs
  (`ids`, `get`, `set`, `patch`, `insert`, `delete`, `fake`, `rand_int`,
  `rand_float`, `pick`); every verb writes the store and broadcasts the
  matching `ChangeEvent`.
- `ValueGen::seeded` and `with_weirdness` — deterministic, anomaly-capable
  value generation; the effect rng is decorrelated from the value rng.
- Every tolled operation on a shaped shell emits a `tracing::debug!` under
  `vantage_faker::shape` — the tap request accounting reads.

## 0.6.10 — 2026-07-28

- Track vantage-diorama 0.10. The requirement stayed at `0.9` when diorama
  released 0.10, which left this crate unresolvable and — more to the point —
  put a second diorama into the graph of anything depending on both. `Dio` and
  `ChangeEvent` from two versions are different types, so that surfaces far from
  its cause.

## 0.6.9 — 2026-07-27

- Track vantage-diorama 0.9 (client-side search and the augmentation spec layer
  removed). No behavior changes here.

## 0.6.8 — 2026-07-24

- Track vantage-diorama 0.8 (draft-servo release). No behavior changes.

## 0.6.7 — 2026-07-23

- `FolderListingShell` implements `get_ref_target` for the `subdir` relation —
  the bare listing rooted at the shell's own path — so the eligible-rows
  dropdown path no longer returns `Unimplemented`.

## 0.6.6 — 2026-07-22

- Track vantage-diorama 0.7 (Servo + ChangeFlash). No faker API changes —
  the crate only consumes `ChangeEvent`, which is unchanged.

## 0.6.5 — 2026-07-15

- Track vantage-diorama 0.6.17: the `scenery_cli` example calls
  `notify_dataset_changed()` (renamed from `invalidate_all()`). No API changes.

## 0.6.4 — 2026-07-05

- Listing rows leave a FOLDER's `size` unfilled (absent) instead of reporting 0:
  a folder's recursive size is the augment's to fill (diorama's gap rule fetches
  exactly those rows), and consumers render the absence as blank, never a lying
  zero. File rows keep carrying their own size. Requires vantage-diorama 0.6.16.

## 0.6.3 — 2026-07-05

- `LiveFolderSim::size_augment()` — the folder-size vista packaged as a dio-level
  augment (`Detail::Fixed`, keyed by the listing's hidden `path` column, merging
  `{size, file_count}`). A listing Dio built with it patches folder rows in place
  as hydration lands, with the size vista's file-count-scaled latency intact —
  one Dio, no second observation anywhere above it. Requires vantage-diorama
  0.6.15.

## 0.6.2 — 2026-07-03

- `LiveFolderSim`: a synthetic, constantly-mutating multi-layer log tree. One shared run loop
  simulates three streams under `{date}/` — an `access_logs_HH` chunked access log (active chunk
  bumps each second at `requests_per_sec × bytes_per_request` bytes; rolls a new `chunk_NN.log` when
  it crosses `chunk_threshold`, sized for ~100 files/hour at defaults), a rare `error_logs` stream
  (one `HH:MM:SS-errors.log` file per error occurrence, gated by `error_pct_per_sec`), and ten
  `events/<type>.log` event files each with its own 1–10% per-second probability of a 2000–4000-byte
  bump. Folders and files carry `created`/`modified`; any leaf mutation touches every ancestor up to
  root. A `backfill` duration replays the algorithm at full speed from `now − backfill` to `now` on
  construction. The listing vista is a `FolderListingShell` reading the live tree on every list,
  declaring a `subdir` HasMany reference so a Dio over a parent folder can traverse into any child
  via `get_ref("subdir", row)`. The folder-size vista is get-only (no list) and fetches with a
  100ms–1s latency scaled by file count — for exercising viewport debounce.
- `live_folder_cli` and `scenery_folder_cli` examples: the former renders the whole tree as a
  `tree(1)`-style outline; the latter opens three reactive `TableScenery` panes (ymd, error_logs,
  events) wired through `Dio::get_ref("subdir", ...)` and refreshed on every sim tick.

## 0.6.1 — 2026-07-02

- `PulseSim`: a generic, config-driven "live aggregate feed". One shared run loop drives three
  coupled tables — a raw `Feed` append log (`{key, delta, updated}`, newest-first, expiring after
  `feed_retention` so the stream visibly flows; `Inserted`/`Deleted`), a derived `Aggregate`
  keyed-upsert (`{key, value, vs_baseline, live}`; `Updated`), and a `Minutes` arrivals time series
  (`{minute, attendees}`, one bucket per `bucket` window, summing only arrivals/positive deltas,
  kept to the last `minutes_window` buckets) — so a subscribed Dio applies changes in place. Per-key
  values mean-revert within a rubber-banded ±`band_pct` of a configured baseline; each key re-fires
  on its own random interval (bursts, never a whole-interval sleep); designated keys periodically
  blip offline. Keys, baselines, rates, retention, buckets, column names, and offline set are all
  config (`PulseConfig`).

## 0.6.0 — 2026-07-01

- Initial release. Synthetic, optionally-live datasource for Vantage.
- `StaticEffect` generates rows once; `FifoEffect` inserts newest-first and expires each after a
  random retention, broadcasting `ChangeEvent`s so a subscribed Dio animates inserts/expiries
  without re-listing.
- Name-aware value generation via the `fake` crate (email, name, phone, city, …) with a type
  fallback (int, decimal, bool, datetime, string).
- `fifo_cli` and `scenery_cli` examples.
