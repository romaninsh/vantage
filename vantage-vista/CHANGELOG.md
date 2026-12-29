# Changelog

## 3.8.0 — 2026-12-29

- `VistaChange::unfold(state, next)` makes a `VistaChangeStream` for a driver whose feed arrives in batches: `next` returns a batch of changes and the state for the following call. An empty batch reads again, and `None` ends the stream. Nothing is read between polls.

## 3.7.0 — 2026-12-26

- `ColumnFamily::Duration` is the family of `duration`, `interval` and `TimeDelta` columns.
- Conditions and sorts evaluated here compare two durations by length when both are CBOR tag 1002. Text such as `2h45m` and SurrealDB's tags 13 and 14 aren't compared by length: convert them with `vantage_types::temporal::duration_cell` first. A tag 1002 value that can't be read matches no `<`, `<=`, `>` or `>=`, and sorts after the durations that can.
- Search and `like` match a duration by the text people see, `2h45m`.
- In Rhai, a duration cell arrives as a `Duration`, and a `Duration` written to a record is stored as one.
- **Breaking:** `where(column, "in", […])` and `"not_in"` refuse a list with `()` or `null()` in it. A list built from rows, such as `rows.map(|r| r.parent)`, fails when one is empty: filter the empty ones out first. Match rows without a value with `where(column, "is", null())`.
- Fix: `<`, `<=`, `>` and `>=` evaluated here match nothing when the cell or the value is null, as in the databases. A row with a null `len` matched `len < 2h`. This holds for every column type.
- Fix: dates stored as CBOR tag 1004 compare as dates and instants. Only the older tag 100 did.
- Fix: sorting a column that mixes dates, instants and text can no longer panic. Dates and instants come first, then text.
- The `contract` feature has `check_durations`, which takes a `DurationFixture`, for drivers that store durations.

## 3.6.2 — 2026-12-24

- `vantage_vista::eval` no longer compares `Tag(13, "2h45m")` durations by length, which 3.6.1 added. Only `vantage-surrealdb` 3.8.0 read durations in that form, and 3.8.1 withdraws it.

## 3.6.1 — 2026-12-24

- `vantage_vista::eval` compares two durations (`Tag(13, "2h45m")`) by length, in conditions and sorts: `45m` sorts before `1h`, and `9900s` equals `2h45m`. It used to compare their text.

## 3.6.0 — 2026-12-22

- Rhai: `table("code").lock().get(id)` inside `atomic` locks the row until the block ends, so of several runs that read it, check it and write it, one gets through. Without `lock()`, two runs on PostgreSQL or MySQL can both pass the check. `lock()` works before `get`, `list`, `first` and `ids`, and after a `ref` it locks the related rows. Outside `atomic` such a read fails with `lock() needs a transaction`, and `lock().count()` is refused.
- `reject_dropped_narrowing` also looks inside `atomic { }` and its `rollback` arm, and treats a dropped `lock()` like any other dropped handle. A host that runs it can refuse an existing script that builds a handle in one of those blocks and doesn't use it: chain the calls or assign the handle.
- `contract::check_atomic_rhai` also runs four claims of one row at once on a backend that accepts `lock()`, and requires one winner.

## 3.5.2 — 2026-12-19

- A script value of type `Ip` written to a row crosses to CBOR as its canonical text, so an address stores as `203.0.113.7` or `2001:db8::1` on every backend.

## 3.5.1 — 2026-12-08

- Tests: the `where_expr` refusal for a backend without native conditions runs on the mock, since a memory Vista now takes them.

## 3.5.0 — 2026-12-03

- `Capability::Binary` (`binary`): the backend stores a `binary` column's bytes and reads them back as CBOR bytes. The capability set is now a `u32` bitset, with room for 32 capabilities (16 used).
- `ColumnFamily::Binary`: `binary`, `bytea`, `blob` and Rust `Vec<u8>`. `bytes` is still no family (a byte count).
- A list, a window, a cursor page and a `watch` change leave out binary columns, after the computed columns are filled; a get of one row keeps them.

## 3.4.0 — 2026-12-03

- `Transaction::defer_check(future)` queues a check to run before the transaction commits; `Transaction::run_deferred_checks()` runs the queue, including checks a check adds.
- `commit` runs the queued checks first, while the transaction is still open. The first failure rolls every participant back and is returned. `rollback` drops the queue.

## 3.3.0 — 2026-11-28

- A write through a `Vista` that fails because it falls outside the set (the error carries `outside_set` anywhere in its source chain) is re-raised naming the vista: the same kind and message, with the `outside_set` and `table` context set to the vista's name, and the original error as its source. A vista built from a spec named `todo` over a table `project_task` reports `todo`.
- `where(|t| …)` takes a closure: on data handles it is `where_expr(|t| …)` under its own name, and `where_expr` stays as an alias. On a rule script's table, `register_rule_vocab` registers `where(|t| …)` as a refusal ("`where(|t| …)` needs a backend that takes relation rules; this table's doesn't"), which a backend's rule vocabulary registered after it replaces.
- `rhai::null_token_hook(engine)`: lets a script parse `null` (Rhai reserves it as a keyword) without registering `null()`, for syntax checks. `register_null` uses it.

## 3.2.0 — 2026-11-26
- `BuildContext`: what a load gives every table a factory builds, reference targets and `base:` tables included. `with_script_host(host)` (`rhai` feature) makes `lazy:` columns compile on that host instead of the fixed one with only the date functions. The script compiles self-contained, its `import`s resolved at the build, so a module the host can't resolve fails the load rather than the first read; an unknown function still fails the first read, naming the column.
- `VistaFactory::build_from_spec_in(spec, ctx)`, provided: a factory that builds `lazy:` columns overrides it. The default builds through `build_from_spec`, and refuses a spec with a `lazy:` column when `ctx` has a script host: "this factory ignores the build context".
- `ColumnSpec::lazy_column_in(name, ctx)`: `lazy_column` on `ctx`'s script host; `lazy_column(name)` is it with the default context.- `where(col, ())` used to match nothing silently; it is now refused with a message naming the column: "where(col): the value is empty (()); use null() to match NULL". An unset `session.uid` in a rule's `where("user_id", session.uid)` fails the rule instead of widening it. `null()` with `"is"` / `"is_not"` matches NULL.
- `FilterOp::Is` / `FilterOp::IsNot`, parsed from `"is"` / `"is_not"`: NULL-safe equality and its negation. `null()` is a Rhai `Null` value distinct from `()`; it stores NULL on a write. Ordering operators refuse it: `where(col): null() can't be ordered; use "is" or "is_not"`; so do `eq` (`where(col, null())`) and `ne` / `"!"`, which SQL can't match against NULL: `where(col): null() needs "is" or "is_not"`.
- `rhai::condition_arg(column, op, value)`: the one rule for a condition's value (`()` refused, `null()` only with `"is"` / `"is_not"`), with its messages; a driver's own `where` (vantage-sql's relation vocabulary) checks through it. `rhai::Null` and `rhai::register_null` give scripts `null()`.
- The in-memory evaluator (`Condition::matches`, the live cache) reads `Ne` as SQL's `!=`: a NULL or absent cell no longer matches it. `IsNot` is the NULL-safe negation.
- `nested_path: name.en_US` on a spec column (`ColumnSpec::nested_path`): the column is one key inside a host column. `VistaSpec::contained_relations()` gives the spec's `contained:` entries plus one `contains_one` per host, declaring the keys its nested columns name, typed as those columns; a deeper path keeps its rest as the key (`geo.lat`), and a one-segment path makes none. It refuses an empty segment, a nested column that is also `expr:` or `lazy:`, and a host that is the column itself, a computed or nested column, or a `contained:` relation or host. A host may also be a declared column. How the key is read is the driver's.

## 3.1.0 — 2026-11-23
- `where_expr(|t| …)` on data handles: the closure gets the backend's table (`TableShell::script_table`) and returns a query expression (`t.ref("tags").where("tag_id", 5).exists()`), which narrows the handle as a native condition (`TableShell::script_condition`). A backend without native conditions refuses: "`where_expr` needs a backend that takes native conditions", naming the table. A handle from `table(name)` is resolved for it.
- `RuleTarget::native_table` / `RuleHandle::native_table`: the table a rule narrows, for a backend's own rule verbs.

## Unreleased
- `ColumnFlag::PerSession` (`per_session`): the column's value depends on who reads it. `VistaMetadata::with_column_flag` adds a flag to a column after the build.

## Unreleased
- A statement that drops a `where_expr`-narrowed handle is refused like one that drops `where`.
- A data verb's `where(column, value)` (handles and rule scripts) given a query expression says so: "`where` takes a value; this is a query expression (from `expr:` or `where(...)`), not a value". `rhai::value_arg` is public.

## 3.0.0 — 2026-11-22

- **Breaking:** `TableShell::insert` returns `(String, Inserted<CborValue>)` instead of
  `(String, Record<CborValue>)`, and `Vista::insert_value` returns `Inserted<CborValue>`. Shell
  implementors wrap the stored row in `Inserted::Created` or `Inserted::Existed`, or answer
  `Inserted::Accepted` when the backend confirms later; callers use `.into_record()`.
- Forwarding, contained and transaction shells pass the outcome through; inserting a row with
  children reports the main row's outcome. The mock shell reports `Created` and `Existed`.
- A transaction re-issues an `Unavailable` error as `Unavailable`, so a caller can still tell
  retry from refusal.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0.

## 2.13.0 — 2026-11-20

- `contract::check_temporal` (feature `contract`): dates, times and instants written through a
  vista come back in the carrier forms of `vantage_types::temporal`, whatever form they were
  written in; they are stored the driver's way (`TemporalFixture::stored`); rows another program
  wrote read the same way (`seed_foreign`); the driver's precision is kept; nulls clear; and
  conditions and order compare by value. A table without inserts gets only the foreign-read
  probe. A fixture whose zone-aware column holds a narrower range (MySQL's `TIMESTAMP`) says so
  with `zone_aware_full_range`. Each driver's contract test runs it on a disposable fixture.

## 2.12.2 — 2026-11-19

- Tests: the Rhai guide and vocabulary fixtures declare the columns their imports and dotted
  writes use, as vantage-table 4.1 requires.

## 2.12.1 — 2026-11-17

- Fix: a script's `insert()` and `upsert()` return the id as an integer when the id column holds
  integers, so `table("t").insert(#{ id: 7 })` gives `7`, not `"7"`. A key that isn't the
  integer's own text (`"007"`) and any other id column still give text.
- `lazy:` column expressions get the date vocabulary (`now()`, `today()`, `date()`,
  `days_between()`, …).

## 2.12.0 — 2026-11-16

- The transaction contract checks a vista narrowed by a parent table and built before the
  transaction: a parent inserted in the transaction admits its child, a parent deleted in it
  admits none, and a rollback undoes both. `TxTables::with_b_of_a` supplies that vista.
- `Tag(101)` (time) compares as its text in `eval`, against another time and against text, like
  dates and datetimes.
- Fix: in `eval`, equality and set membership compare two datetimes by instant, as ordering
  does. A `Tag(100)` date equals midnight UTC of that day, and the same moment in two offsets is
  equal; before, `Eq` compared their text while `<` and `>` compared instants.
- Fix: `with_query` checks every order column is declared before applying any. An unknown
  tie-breaker after a refused column was handed back in the residual instead of failing.

## 2.11.0 — 2026-11-14

### Behaviour change

- With the `rhai` feature, chained `.sort()` now adds columns; previously the last call won.
  `table("bid").sort("rate", "desc").sort("placed_at")` ranks by rate and breaks ties by time.
  The first `sort` still replaces the Vista's own order, and a `sort` after `ref(..)` starts a
  new order. `Handle::query()` folds the same way.

### Added

- With the `rhai` feature, `table(..).delete_all()` deletes every row in the handle's set
  (`table("claim").where("status", "draft").delete_all()`). It needs `Delete` and is refused when
  `DeleteAll` is denied alone, as a policy's bulk-delete rule does.
- Multi-column order. `VistaQuery::then_by` holds the tie-breaker columns after `order`, with
  `then_order`, `orders()` and `copy_order_from`; `with_order` replaces both. `Vista::add_order`
  appends a tie-breaker (with no order applied it acts as `set_order`), and `set_order` clears
  them. `TableShell::add_order(column, dir)` defaults to `Unsupported`, so a shell that orders by
  one column refuses it, and `Vista::with_query` hands the whole order back in the residual for
  the caller to sort. `ForwardShell`, the blanket impl, transaction shells and `MockShell`
  forward or record it. `eval` sorts by every column in turn, and `VistaQuery::key` covers the
  tie-breakers (a query without them keeps its key).

### Other

- With the `rhai` feature, `RecordDraft::table()`: the table the row belongs to, `None` for a row
  reached through `ref(..)` or over a Vista in hand. vantage-actions reads it to bind `row` when a
  script calls a table-bound action with a record of that table.
- Fix, on every backend: a nested insert took a declared dotted column (such as a read-through
  `investor.name`) for has-one child data, creating a parent row or failing with "relation given
  both a record link and child data". A key the Vista declares as a column is now a plain field;
  the `relation.column` shorthand applies only to undeclared keys.
- `cbor_cmp` and in-memory conditions take a CBOR date (`Tag(100, Text)`) as its text against
  text, and as midnight UTC against a datetime. Before, a date compared by its debug text, so a
  date column sorted and filtered apart from the store that holds it.

## 2.10.0 — 2026-11-11

- `TableShell::comparable_condition(&Condition) -> Condition` (default: identity) and
  `Vista::comparable_query()`: the query with each condition's operand typed the way the source
  stores it (a record link, a datetime). `query()` is unchanged, so chips and cache keys still see
  what the user typed. `ForwardShell`, the blanket impl and transaction shells forward it. A live
  follower compares pushed rows against `comparable_query()`, so a typed filter keeps its row.
  `Vista::comparable_condition` and `Vista::comparable(&VistaQuery)` type one condition, or a
  query the Vista never applied, the same way.
- `cbor_cmp` orders datetimes by instant: SurrealDB epoch pairs (`Tag(12)`) and RFC 3339 text
  (`Tag(0)`), in any mix and any offset. Before, they compared by debug or lexical text, so
  `+02:00` times sorted wrongly. A datetime against plain text still compares as text.
- A condition that cannot be evaluated over rows held in memory (it reads through a cell that is
  not a map, e.g. `place.id` where `place` is text) logs one warning per table and condition
  column. It matches no rows, as before.
- With the `rhai` feature, `table(name)` refuses inside a `lib/` helper module ("pass
  table("t") in as an argument"), through `ModuleDir::is_helper_call`. Requires vantage-rhai 1.5.0
  and vantage-core 1.3.0.

## 2.9.0 — 2026-11-07

- `preview_script` shows the script's `limit`/`offset`. They were dropped, so
  `table("orders").limit(20)` previewed with no limit at all.
- `TableShell::preview_window(offset, limit)` and `Vista::preview_window`: the preview of a row
  window. The default puts the window in the note (`Preview::with_window_note`); a shell that
  pages in its query overrides it and renders the window there. `ForwardShell` and transaction
  shells forward it.

## 2.8.0 — 2026-11-01

- `Capability::DeleteAll`, so a rule can deny bulk delete alone. `Delete` implies it: shells
  don't advertise it, and `Vista::capabilities()` lists it wherever `Delete` is and no rule denies
  it. `delete_all` needs `Delete` and an undenied `DeleteAll`; denying `Delete` takes both.
- The contract probes `delete_all` under `DeleteAll`. Capability sets serialize a `delete_all`
  entry.
- A contained target under a parent's update denial is denied `DeleteAll` too.

## 2.7.0 — 2026-11-01

- Write denials: `Denials` on `VistaMetadata.denials`, added with `Vista::deny()` and read with
  `Vista::denials()`. A denied write is refused with an `ErrorKind::Forbidden` error (`forbidden`,
  `forbidden_column`) whose context leads with `forbidden: <table>` and `rule: <rule>`, plain text.
  Denials only accumulate: clones and narrowed copies keep them.
- `Vista::capabilities()` leaves out the capabilities a rule denies.
- A patch that sets a denied column is refused; replace and upsert keep its stored value instead
  (a calculated one is dropped). With `Insert` denied, `upsert_value` is refused, and so is a
  `replace_value` of a row that doesn't exist.
- A contained target inherits its parent's update denial, and a denial of its host column; under
  a parent without `Update` its writes are refused `Forbidden`.
- Mocks: `MockShell::with_denials`.

## 2.6.1 — 2026-11-01

Requires vantage-core 1.2.0: a transaction keeps a `Forbidden` refusal's kind when it reissues it.

## 2.6.0 — 2026-10-31

Requires vantage-rhai 1.4.0.

- MongoDB (replica sets) and SurrealDB 3+ take part in a `Transaction`; each SurrealDB transaction
  runs on its own connection. The in-memory store gets transactions too: one claim per store (a
  second transaction waits 2 s, then gets a busy error) and a row journal replayed at commit.
- `TxSlot` is the shared slot behind the SQL, MongoDB and SurrealDB transactions.
- Datasources without transactions (CSV, REST and GraphQL, Kubernetes, AWS, SpacetimeDB, cmd,
  log-writer) write directly inside an `atomic` block, and the run log says so:
  `atomic: "<table>" has no transactions; its writes landed directly`.
- A `Transaction` over several databases commits them in order. `rollback (e, committed)` in Rhai
  names the tables that had already landed when a later database failed.
- A cancelled run's rollback arm keeps its children, so it can still notify and log.
- `contract` gains the shared checks drivers run for these cases.

## 2.5.0 — 2026-10-30

Requires vantage-rhai 1.3.0.

- `atomic { … } rollback (e) { … }` in Rhai: every table handle used inside the block reads and
  writes through one `Transaction` per database. The block commits at its end and rolls back on a
  `throw`, a cancel or a timeout (30 s for the block, 10 s for the rollback arm). A nested `atomic`
  throws, and `AtomicScope::is_active` lets a host refuse its own calls inside a block. It is built
  from `AtomicVocab`, `AtomicScope`, `AtomicClock` and `Stop`.
- `ResolverCell` holds a resolver a script can swap, and `VistaResolver::adopt` lets a resolver
  take over another's handles, so the handles in a block resolve through the transaction.
- `contract::check_atomic_rhai`, run with a `TxFixture`, is the shared test of `atomic` blocks for
  drivers.

## 2.4.0 — 2026-10-29

- `Transaction` wraps any Vista (`tx.wrap`, or `tx.resolver` for a resolver) so its reads and
  writes land together on commit or not at all. A datasource joins the transaction when its Vista
  is wrapped and begins it on first use. Refs reached through a wrapped Vista are in the
  transaction too. `tx.commit()` returns `Committed`, the tables it wrote.
- `Vista::lock()` makes a read take row locks where the datasource supports it. `TableShell` gains
  `rebind` and `set_lock`; a shell that can't take part refuses with `"<table>" can't take part in
  a transaction`.
- `contract::check_transactions`, run with a `TxFixture`, is the shared transaction test for
  drivers.

## 2.3.0 — 2026-10-28

- The Rhai table handle has `offset(n)`: it skips the first `n` rows of the narrowed, sorted set,
  as SQL's `OFFSET`. With `limit(m)` it picks rows `n` to `n + m - 1`, in whichever order the two
  are called. Several `offset` steps after the last `ref` add up (several `limit` steps still keep
  the smallest), so a later step never widens the set. A negative `n` throws "offset can't be
  negative".
- Reads with an offset: a shell advertising `Window` reads `fetch_window(offset, limit)`; any
  other reads the leading window `fetch_window(0, offset + limit)` and drops the first `offset`
  rows. With no limit and no host cap the set is listed and the first `offset` rows dropped.
  `first()` returns the row at the offset, `count()` counts what `list()` would return (the total
  minus the offset, never below 0, then capped by the limit), and an offset past the end reads
  nothing.
- An offset before a `ref` picks the parent rows it follows, as a limit does, and `import_from`
  copies only the source rows in its window. A handle with an offset can't be written through
  ("writes need a set defined by conditions; drop offset(n)"), `Handle::query()` refuses it like
  `limit`, and dropping an `offset(..)` result is the same discarded-narrowing error as any other
  narrowing verb.

## 2.2.2 — 2026-10-26

- Two catalog tests are folded into one (re-registering a model replaces its loader, seen through a
  cloned resolver) and a contract test another test already covers is dropped: 271 tests become
  269 with the same coverage. No API or behaviour change.

## 2.2.1 — 2026-10-25

- A test whose assertions another test already makes is dropped. No API or behaviour change.

## 2.2.0 — 2026-10-25

- `IdGenerator` (moved here from vantage-table, which re-exports it) says how a writer mints a new
  record's id: `UuidV7` (the default), `UuidV4`, `Short(ShortId)`, `Custom`, or `Fallible`, a
  closure that can fail. `ShortId::new(length, alphabet)` makes ids of a fixed length from an
  alphabet (`ShortId::BASE58`, `ShortId::ALNUM`, or your own), each character drawn uniformly from
  the OS random source. Writers mint through `IdGenerator::try_generate`, so a failing generator
  fails the write that asked for the id.
- A table declares its generator in `VistaMetadata::id_generator` (`with_id_generator`).
  `Vista::id_generator()` reads it, and `Vista::with_id_generator()` adds one to a Vista whose
  metadata a driver factory built. Narrowing and clones keep it.
- The Rhai `insert` and a `record()` draft's first `flash()` mint a missing id from the table's
  generator instead of always using a UUIDv7. The id is still minted once, before the first
  attempt, and a retried flash reuses it. An insert of an id already in the set still returns the
  stored row.

## 2.1.0 — 2026-10-18

- `Capability::WritesReachHooks` (`writes_reach_hooks`): every write the vista advertises runs
  through a `Table`, so its hooks (audit stamps, generated ids, access checks) see it. The contract
  checks treat it as a declaration with no probe.
- Rule scripts (`rhai` feature): `RuleHandle` is the `table` a rule script narrows, over a
  `RuleTarget`. `register_rule_vocab` gives it `where(column, value)`, `where(column, op, value)`,
  `before_insert`/`before_update`/`before_save`/`before_delete(fn)` and `remove_column(name)`,
  and nothing that reads, writes, sorts, limits, searches or reaches another table: those are
  "function not found". `eval_rule_script(host, code, env, &handle)` runs one with the handle as
  `table`. A hook closure's `throw` refuses the write with its message, and so does any other
  failure inside it. `RuleHandle::verbs` lists what the script did, as `RuleVerb`s. `RuleVerb`
  and `HookOn` are `#[non_exhaustive]`.
  `RuleHookInput` (`#[non_exhaustive]`) is `Record`, `Id`, `Delete { id, row }` or
  `Update { record, stored }`. A `before_delete(|id, row| …)` closure gets the stored row, and a
  `before_update` / `before_save(|record, stored| …)` closure gets the row as it was before the
  write (unit on an insert), so a rule can refuse moving a row it may not touch into a set it
  may. The one-argument forms still get the id or the record alone.

## 2.0.1 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`, and tests that covered nothing
  another test didn't are dropped. No API or behaviour change.

## 2.0.0 — 2026-10-14

### Breaking changes

- `TableShell::clone_shell` is gone: `Clone` is a supertrait (`CloneTableShell`), so every shell
  clones with its narrowing.
- Shell methods no longer take a `&Vista` parameter.
- `fetch_page`, `fetch_next`, `set_page_size` and `fetch_window_counted` are replaced by
  `fetch_window(offset, limit) -> Page { rows, total }` and `fetch_cursor(token, limit)`.
- `stream_vista_values`, `Vista::stream_values`, `VistaRowStream` and `stream_from_list` are
  removed; use `list`.
- `get_vista_value_with_row` and `Vista::get_value_with_row` are removed; use `get` (diorama's
  `Fetch::Custom` receives the row).
- `get_vista_some_value` is removed; `Vista::get_some_value` is `fetch_window(0, 1)`, with no
  fallback to `list`.
- `aggregate_vista`, `Vista::aggregate` and `AggregateSpec` are removed.
- `add_eq_condition`, `add_op_condition` and `Vista::add_condition_eq` become
  `add_condition(&Condition)` / `with_condition`.
- `add_raw_condition` becomes `add_native_condition(NativeCondition)` / `with_native_condition`.
- Shell `add_search`/`clear_search` and `add_order`/`clear_orders` become `set_search(Option)` and
  `set_order(Option)`.
- `with_id(&mut self)` is `with_id(self)`; `set_name` is `with_name`.
- The shell's reads and writes are renamed: `list_vista_values` → `list`, `get_vista_value` →
  `get`, `get_vista_count` → `count` (required), `replace_vista_value` → `replace`,
  `patch_vista_value` → `patch`, `upsert_vista_value` → `upsert` (no replace-then-insert default),
  `delete_vista_value` → `delete`, `delete_vista_all_values` → `delete_all`, `import_vista_values`
  → `import`, `watch_vista` → `watch`. `Vista::get_count` is `Vista::count`. `rhai_env` is
  folded into `register_rhai_extensions`.
- `insert_vista_value` and `insert_vista_return_id_value` become one `insert(Option<&str>, ..)`;
  a `None` id means the backend makes one.
- `get_ref_target`, `get_contained_ref`, `contained()`, `get_ref_kinds`, `list_contained` and
  `VistaMetadata::{contained, with_contained}` are replaced by `get_ref(relation, Option<&Record>)`
  and `references()`; `get_ref(rel, None)` gives the bare target.
- `ContainedSpec` and `ContainedKind` are gone: a contained relation is a `Reference` with a
  `ContainsOne` or `ContainsMany` kind.
- `capability_flag` and `default_error` are replaced by the `Capability` enum and
  `unsupported(Capability)`.
- The `VistaCapabilities` `can_*` fields are a set: `has(Capability)`, `with`, `without`, `iter`.
  `can_count`, `can_fetch_page`, `can_set_page_size`, `can_invalidate`, `can_traverse_to_set`,
  `can_traverse_in_columns` and `can_build_ref_via_script` are dropped; `can_fetch_next` is
  `Cursor` and `can_traverse_to_record` is `Traverse`.
- `Vista.source` is private; wrap a shell with `map_shell`, which keeps the name and the applied
  query. Read the narrowing from `query()` / `is_narrowed()`.
- `index_key` is replaced by `VistaQuery::key()`.
- `preview_query` (JSON) is `preview() -> Preview { query, note }`; `Preview::new()` takes no
  driver and a serialised `Preview` has no `driver` field. Read the driver from `driver_name()`.
- The metadata vocabulary is `columns`, `column`, `id_column`, `title_columns`, `references`,
  `reference`, `driver_name`. Removed: `get_column_names`, `get_column`, `get_id_column`,
  `get_title_columns`, `get_references`, `list_references`, `get_reference`, `has_auto_id`,
  `driver()`, `can_watch` (use `capabilities().has(Capability::Subscribe)`).
- `EmptyShell` and `Vista::empty` are removed; tests use `MockShell`.
- `ContainedShell` is crate-private, and so are `ForwardShell`'s internals; write wrappers with
  `forward_table_shell!`.
- `Vista::add_search`, `add_order`, `clear_search` and `clear_orders` become
  `Vista::set_search(Option)` and `set_order(Option)`.
- `mocks` (`MockShell`) is behind the `mocks` feature; `mocks::mock_shell` is private.
- `AnyExpression` and `ExpressionLike` moved to vantage-expressions.
- `rhai::TargetResolver`, the driver `*SpecResolver` aliases and vantage-vista-factory's
  `ModelLoader` are replaced by `VistaResolver`, held as `Arc<dyn VistaResolver>`.
  `SpecResolver<S>` is a trait (any `Fn(&str) -> Option<S>` is one), held as
  `Arc<dyn SpecResolver<S>>`.
- The rhai `capabilities()` map takes its keys from `Capability::iter()` (`insert`, `order`,
  `window`, `filter_ops`, …); the old `can_*` keys read as `()`.
- Rhai `count()` no longer checks `can_count`.
- A join traversal needs the target to declare the join's `to` column; traversal errors name the
  relation and the column.
- Rhai `Handle::over`, `Handle::steps`, `Step`, `lazy_value_closure` and `LazyValueFn` are
  crate-private.
- Rhai `Handle::with_base_vista(verb, FnOnce(&mut Vista))` is
  `Handle::with_native_condition(verb, NativeCondition) -> Result<Handle>`.
- Rhai `eval_augment_source`, `AugmentSourceFn`, `eval_lazy_expression` and
  `augment_source_closure` are removed; a computed column is `Column::with_expression`.
- `Reference::new` and `Reference::contained` become `Reference::has_one`, `has_many`,
  `contains_one` and `contains_many`. `with_build_script` returns `Result` (joins only), and
  `with_key` is crate-private.
- `Reference::foreign_key()` is crate-private (read `keys`); `ReferenceKind::default()` is gone.
- `Reference::narrow(target, row, coerce)` is `narrow(target, row)`; a driver that re-tags ids
  does it in its own `add_condition`.
- `ContainedRefResolver` is gone: `build_contained_vista` takes
  `Option<Arc<dyn VistaResolver>>`, keyed by `reference.target`, and an
  `Option<ContainedWriteback>` (`None` builds the bare, read-only target).
- `TableShell::{columns, references, id_column}` become one `TableShell::metadata()`;
  `Vista::columns`/`references`/`id_column` are unchanged.
- `VistaSpec::resolve_id_column()` and `resolve_id_column_or(fallback)` become
  `resolve_id_column(default)`.
- `ReferenceSpec::foreign_key_or(relation)` is `foreign_key(relation)`.
- `VistaMetadata::with_column_at` is crate-private; `with_columns_at` stays.
- `VistaSpec`, `ColumnSpec`, `ReferenceSpec`, `ContainedYaml` and `NoExtras` are
  `#[non_exhaustive]`: use `VistaSpec::new(name)`, `ColumnSpec::new()`, `NoExtras::default()`.
- `Column.original_type` is `Option<String>`; `Column::untyped(name)` declares no type, and a YAML
  column without `type:` is untyped.
- `DataVocab::{describe, read, read_write, read_write_with}` and its public fields are replaced by
  `DataVocab::new(terminals).with_resolver(..)`. `Terminals` is `Describe | ReadWrite`
  (`Terminals::Read` is gone: use `ReadWrite { limit, writes: Writes::Denied(msg) }`), and
  `Terminals` and `Writes` are `#[non_exhaustive]`.
- The rhai items left the crate root: `vantage_vista::rhai::{DataVocab, Handle, RecordDraft,
  run_script, …}`.
- Rhai `Record.save()` is `flash()`.
- vantage-vista-factory is deleted. `VistaCatalog` is `vantage_vista::Catalog::new().with(name,
  loader)` and `catalog.vista(name)`; `Relation` is a `Reference`, traversed with
  `reference.narrow(catalog.vista(&reference.target)?, &row)`.
- Column flags are a `ColumnFlag` enum (`Id`, `Title`, `Searchable`, `Orderable`, `Mandatory`,
  `Hidden`, `RequestParam`, `Calculated`, `Auto`, `Other(String)`) behind `with_flag`, `has_flag`
  and `flags()`. The `flags::*` constants, the public `Column.flags` field and
  `Column::{hidden, is_hidden, is_id, is_title}` are removed.
- Every item is at the crate root only; the `column`, `filter`, `sort`, `spec`, `factory`,
  `impls`, `reference`, `metadata`, `capabilities`, `contained`, `source` and `vista` modules are
  private. Public modules: `contract`, `eval`, `mocks`, `prelude`, `rhai`.
- The prelude is `Capability`, `CborValue`, `Condition`, `FilterOp`, `SortDirection`, `Vista`,
  `VistaQuery`, `VistaResolver` and the vantage-dataset value-set traits. `TableShell`,
  `VistaCapabilities` and `VistaFactory` left it.
- `RecordDraft::{new_row, load, from_row}` drop the resolver parameter and resolve through the
  handle's (`Handle::with_resolver` is public). `Handle::resolve`, `run_script` and
  `preview_script` take a `VistaResolver`.
- A dotted path a shell can't evaluate, a declared dotted column included, is refused as
  `Unimplemented` through `condition_column_error`, so `Vista::with_query` hands it back.
- `Vista` refuses `fetch_window` past offset 0 without `Window`, `fetch_cursor` without `Cursor`
  and `watch` without `Subscribe`, before the shell is called. Every shell that lists answers the
  leading window `fetch_window(0, n)`.
- `MockShell` refuses a dotted path ("nested paths are not evaluated") and an undeclared column;
  `MockShell::with_replace_requires_existing` is removed.
- `eval::path_get` is crate-private; read cells with `eval::cell_get(row, path, &metadata)`.
- `ReferenceSugar` is `#[non_exhaustive]`.
- Rhai `modify:`, augment and reference scripts end on a table handle; a statement that narrows a
  handle and drops it is an error when the script compiles.
- Rhai `limit(n)` reads only through `fetch_window(0, n)`; a refused leading window throws.
- Rhai writes are gated by the Vista's capabilities and throw `unsupported(..)`; a denied
  `delete` throws instead of returning `false`; `upsert` needs only `Update`; `import_from` needs
  `Import`.
- Rhai `references()` reports YAML kind names (`has_one`, …); `Record.rejection()` is
  `#{ message }`; a `ref` over an undeclared relation is `unknown_relation` (not found).
- Rhai `new_id` reads the id column's `ColumnFamily`: `i128`, `u128`, `isize`, `usize`,
  `Option<i64>` and Rust `type_name` paths are numeric and need `auto` or an explicit id.

### Other changes

- `Capability`, `unsupported(Capability)` and `unknown_relation(relation)` (a not-found error).
- `VistaQuery { conditions, search, order, native }` with `key()`, `is_empty()` and builders;
  `Condition` and `NativeCondition`.
- `Vista::with_query(&VistaQuery) -> (Vista, VistaQuery)` applies a query and returns the clauses
  the shell refused.
- `Page::from_listing(rows, offset, limit)` cuts any window from a full listing.
- `VistaResolver` and `Catalog`; any `Fn(&str) -> Result<Vista>` is a resolver.
- `ReferenceSpec::to_reference(relation, source_id)` lowers a YAML reference, multi-key `keys:`
  included. `ReferenceKind::as_str()` gives the YAML name.
- `eval` module: `Condition::matches`, `VistaQuery::matches`, `VistaQuery::sort_rows`,
  `VistaQuery::is_locally_evaluable`, `cell_get` and `cbor_cmp`.
- `VistaQuery::cmp_rows`: the one row comparator, shared by `sort_rows` and diorama's sorted splice.
- In-memory search matches numbers, bools, tagged values and nested cells; a blank needle matches
  every row.
- In-memory sorting puts null and absent cells last in both directions and breaks ties on id;
  `3 == 3.0`.
- `condition_column_error(metadata, column)`: the one refusal a shell returns for a column it
  doesn't take.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is
  (`VistaMetadata::search_columns`).
- `ColumnFamily` and `Column::family()` classify a column's declared type (spec, SQL or Rust type
  names).
- `ColumnFlag::RequestParam` (YAML `request_param`): the value goes to the backend and rows
  needn't carry it.
- `MockShell::get_only()`, `gated(..)`, `get_log()` and `max_concurrent_gets()`.
- `MockShell::calls()` (`MockCalls`): call counters shared by clones.
- Rhai `Handle::query()` folds a handle's steps into one `VistaQuery`.
- `rhai::script_tables` builds a driver's `table(name)` resolver over its factory.
- `rhai::reject_dropped_narrowing(ast, what, has_value)`: the dropped-handle check for statement
  scripts.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 1.2.1 — 2026-10-07

- `MockShell::get_vista_value` honours the vista's filters.
- Rhai `RecordDraft.delete()` leaves the draft's status unchanged when writes are denied.

## 1.2.0 — 2026-10-05

- **Breaking:** `VistaCapabilities::can_confine_writes` (a struct literal that lists every field
  needs it). `Vista` refuses by-id writes through a narrowed handle whose shell doesn't advertise it.
- `TableShell` write methods document the write contract; `MockShell` follows it (it used to fail
  loudly on duplicate inserts and missing deletes, and `delete_all` ignored its filters).
- `flags::AUTO`, `Vista::has_auto_id()`: the backend makes the ids. `Vista::is_narrowed()`.
- **Breaking:** Rhai writes go to the whole narrowed handle (`where`, `search`, `ref`) and stay in
  its set; `sort` is ignored; a handle with `limit` refuses writes.
- **Breaking:** Rhai `delete` returns `true` unless writes aren't allowed (`false`): a missing row or
  one outside the set is `true`.
- A `ref` over no rows takes no inserts (`Conflict`).
- Rhai `insert` and a new record's `save()` without an id mint a UUIDv7 before the first attempt
  (a record reuses it on retry); an id column flagged `auto` asks the backend instead; a numeric
  id column without `auto` is an error.
- Rhai `insert` of an id already in the set returns the id; one outside the set throws `Conflict`.
- **Breaking:** `import_from` reports `#{ inserted, skipped, rejected, cancelled }`; a row that
  conflicts with a narrowed target is `rejected` and the import carries on.

## 1.1.2 — 2026-10-04

- Narrowing statements on `self` in `modify:`/augment scripts accumulate with earlier extension verbs.

## 1.1.1 — 2026-10-04

- Error messages carry context fields instead of formatted text.
- `VistaSpec::resolve_id_column(_or)`, `ColumnSpec::has_flag`, `ReferenceSpec::foreign_key_or`,
  `SpecResolver<S>` and `resolve_base_spec` for driver factories.
- `ForwardShell`: a wrapper shell forwards every `TableShell` method to its inner shell unless it
  overrides it, `columns()` included. `forward_table_shell!` implements it; `clone_shell` is
  required, and methods the block leaves out now forward instead of keeping the trait defaults.
- `Vista::empty(name)` over the new `EmptyShell`: no columns, rows or capabilities.
- `stream_from_list` and `VistaRowStream`, the default `stream_vista_values` for any shell.
- `ForwardShell` streams and upserts through the wrapper's own list, replace and insert.

## 1.1.0 — 2026-10-03

- Computed columns: `Column::with_expression(code)` (Rhai over `row`), `is_computed()`,
  `expression()`. The Vista fills them on every read, drops them from writes, and refuses them
  in conditions, ordering, aggregates, has-many joins and nested-insert links.
- `ColumnSpec::lazy_column(name)` lowers a spec `lazy:` column; `VistaMetadata::with_column_at`,
  `with_columns_at`.
- **Breaking:** `Column` is `#[non_exhaustive]` and gains a private field, so it can no longer be
  built with a struct literal; use `Column::new` and its builders.
- Script `count()` respects `limit(n)`.
- Row-by-row `import_from` skips an id the target already holds and carries on; any insert
  error stops the import.

## 1.0.0 — 2026-10-03

- `DataVocab { resolver, terminals }`: one script vocabulary. `table(name)` returns an immutable
  `Handle` narrowed by `where`, `sort`, `search`, `limit` and `ref`.
- Script reads `list`, `get`, `first`, `count`, `ids`; writes `insert`, `upsert`, `patch`,
  `delete`, `import_from`. `patch` / `delete` return `false` for a missing row.
- `record()` / `record(id)` drafts (`RecordDraft`) that save only changed fields.
- `Terminals::{Describe, Read, ReadWrite}` and `Writes::{Allowed, Denied}` pick what a host allows.
- `rhai::block_on` runs script futures with or without a tokio runtime.
- `TableShell::upsert_vista_value` and `Vista::upsert_value`.
- **Breaking:** `ConventionalVocab`, `ShellVocab`, `FetchVerbs`, `RhaiVista`,
  `register_conventional_onto` and `register_fetch_verbs` are removed, with the script verbs
  `add_condition_eq`, `add_condition`, `add_order`, `add_search`, `set_page_size`, `with_id`,
  `get_ref` and `get_some`.
- **Breaking:** `run_script` takes a `Writes`; `preview_script` and slot scripts end on a handle.
- **Breaking:** backend extension verbs register on `Handle` and work on `self` only.
- `limit(n)` applies to `ref` traversal and to `import_from` sources.
- A `ref` from an empty parent set reads nothing.
- Errors from narrowing steps name the step.
- Extension verbs no longer change a stored handle.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-dataset` 1.0.0,
  `vantage-rhai` 1.0.0.

## 0.6.26 — 2026-09-08

- **Breaking:** `FilterOp` gains a `Like` variant — a pattern match on text,
  spelled by whichever backend can (SurrealDB's fuzzy `~`, SQL's `LIKE`).
  The enum is deliberately not `#[non_exhaustive]`: every source's
  `add_op_condition` is an exhaustive match, so a new operator forces each
  backend to decide rather than silently falling into a wildcard. A source
  with no spelling for it returns `Unimplemented` and the consumer evaluates
  it locally.
- `FilterOp::parse` takes a symbol or a word (`">="`, `"gte"`);
  `split_prefix` peels a leading operator off a typed value (`">30"` →
  `(Gt, "30")`); `display_symbol` renders one for a label. The rhai
  vocabulary's `parse_op` now delegates to `parse`.

## 0.6.25 — 2026-09-05

The `rhai` feature runs on `vantage-rhai` hosts instead of bare engines.
Every script is bounded (`Limits::background()`), compiled through one
cache, and no site builds an engine per call any more — `lazy_value_closure`
used to build one **per record**.

- `ConventionalVocab(TargetResolver)`, `ShellVocab(&Vista)` and
  `FetchVerbs { limit }` are `Vocab` impls; `register_conventional_onto` /
  `register_fetch_verbs` stay as one-line shims for callers that still hold
  an `Engine`.
- **Breaking:** `eval_ref_script`, `eval_modify_script`, `eval_augment_source`
  and `eval_lazy_expression` take `&Host` and an `Env` instead of `&Engine`;
  `row`/`self` arrive as `Env::var` bindings. `lazy_value_closure(&str)`
  returns `Result<LazyValueFn>` and compiles once. `dynamic_to_json` is gone
  in favour of `vantage_rhai::to_json`.
- `run_script` / `preview_script` build a one-shot host each; `preview_script`
  keeps its no-fetch guarantee by not registering `FetchVerbs`.
- The CBOR ↔ `Dynamic` converters (`cbor_to_dynamic`, `dynamic_to_cbor`,
  `record_to_map`, `map_to_record`, `record_to_dynamic`) are public and
  round-trip arrays and maps, so drivers stop keeping private copies.
- `TableShell::rhai_env(env)` lets a driver add its constants (SurrealDB's
  `me`) to an evaluation without an `on_var` hook.

## 0.6.24 — 2026-09-01

- Nested insert: a bare **scalar** under a relation key links an existing
  record — the value is stamped into the has-one reference's foreign-key
  column, the same column a co-inserted child's id would land in. Before,
  only a map (insert a child) or a list of maps was accepted, so
  `bakery: <record id>` was rejected outright. A scalar on a has-many
  relation is still an error.
- Nested insert refuses a has-one relation given **both** a link and
  child data (`bakery: <id>` beside `bakery.name:`, or a plain
  `bakery_id:` beside a `bakery:` map). The child's insert would have
  overwritten the link silently, creating a record nobody asked for.

## 0.6.23 — 2026-08-29

- `TableShell::import_vista_values` + `VistaCapabilities.can_import`: a
  driver-native bulk load — one round-trip for a whole record set (SQL
  COPY, Surreal batch insert), all-or-nothing by contract. Defaulted, not
  required: a driver that stays silent honestly refuses, and consumers
  fall back to per-record inserts where partial progress is reportable.
  `Vista::import_values` forwards. No shipped driver advertises it yet.

## 0.6.22 — 2026-08-16

- `TableShell::preview_query` renders the query a driver would send, without
  sending it. It is required, not defaulted: adding a driver now forces an
  answer rather than letting it inherit silence. The answer is a free-form,
  driver-shaped `serde_json::Value` carrying a `driver` key — SQL returns its
  `sql`, GraphQL its `query`, a cmd datasource the script and scope that build
  its argv. Drivers with no query to show say so in a `note`.
- The method is synchronous and performs no I/O, by contract. A value known only
  at fetch time renders as a placeholder rather than being awaited, which is what
  makes preview safe to expose where fetching is not.
- `preview_script` runs a builder script on an engine carrying the conventional
  verbs and *no* terminal fetch verbs, returning the rendered query. `list()` on
  that engine is an unknown function, so the guarantee that nothing is fetched is
  structural rather than a promise about how the API is used. The script needs no
  terminal verb: its final expression is the query itself.
- `Vista::preview_query` forwards to the shell.
- `serde_json` is no longer optional — the preview type is part of the trait.

## 0.6.21 — 2026-08-12

- `MockShell::with_id_prefix` qualifies every id with a prefix, the way a driver
  that owns its key space does: a record inserted as `abc` is stored, and
  reported back, as `client:abc`. It gives a test a driver that renames what it
  is handed, without a real database.
- `MockShell` reports the id it stored a record under in the vista's id column,
  not in a literal `id` field, and its returning insert reports the same id its
  by-id insert stores under. A caller that reads the id back off an insert now
  gets one answer from both paths, whatever the id column is called.
- Doc fix: `TableShell::get_ref_target` described the typed
  `get_ref_target::<EmptyEntity>` a driver should forward into. That method is
  gone; the erased `get_ref_target_erased` replaces it.

## 0.6.20 — 2026-07-30

- `MockShell` serves windows and counts without copying the store. The obvious
  implementations — list everything, slice; list everything, take a length —
  copied every record per request, which on a 200k-row mock turned each "fast"
  page into a near-second stall and drowned out the shaped faker's latency
  knobs. Filtering and ordering now work over references; only the returned
  window is cloned.
- `MockShell::get_record` / `record_ids` — store-side snapshots for effects and
  tests inspecting what they are about to mutate, bypassing conditions and the
  `fail_reads` guard.

## 0.6.19 — 2026-07-28

- Doc fix: an intra-doc link on `Vista::aggregate` spelled out a target the
  label already resolved to, which `-D warnings` rejects. No code change.

## 0.6.18 — 2026-07-28

- **`AggregateSpec` and `Vista::aggregate`** — an aggregation derives a *new
  vista*, not a value. `count(*)` yields one row and `GROUP BY` yields one per
  group, and either can then be conditioned, ordered or counted like any other
  set, so every consumer keeps the one shape it already handles instead of
  growing a scalar special case. `TableShell::aggregate_vista` returns
  `Ok(None)` for "this driver cannot answer that" — distinct from an empty
  result, because the caller's fallback is to reduce over the rows it holds,
  which is a different question with a different answer. "Can't" must never
  collapse into a number.

- **`fetch_window_counted`** returns a window together with the grand total,
  when the driver learned it from the same response. Paginated APIs generally
  state their total in the envelope; asking for it separately is a second round
  trip for something already in hand. `None` means this response carried no
  total, and `get_count` is still there when one is required.

## 0.6.17 — 2026-07-26

- The live-subscription contract is now written down on `TableShell::watch_vista`:
  callers always pass the full vista and drivers deliver best-effort, so a
  consumer never branches on whether a backend filters row-, select- or
  table-wide. Four promises hold everywhere — the stream may be coarser than the
  vista; pushed rows may fall outside its conditions (the driver reconciles, or
  the consumer must); `Invalidated` means re-read everything; ending the stream
  is normal and consumers resubscribe.
- `can_subscribe` and `can_invalidate` are documented — the only two
  `VistaCapabilities` fields that carried no docs. `can_subscribe` states that it
  is an *attempt* to push, not a delivery guarantee, and that a driver must not
  advertise it over a feed needing setup nobody has confirmed.

## 0.6.16 — 2026-07-23

- Conventional Rhai vocabulary gains `add_condition("col", "op", value)` — the
  operator form alongside `add_condition_eq`. `op` is a symbolic name
  (`eq`/`ne`/`gt`/`gte`/`lt`/`lte`/`in`/`not_in`); it lowers to
  `Vista::add_condition`, so a scripted narrowing (relation traversal, a
  drill-down, a filter toggle) can push a non-equality condition into the query
  on backends that support it.

## 0.6.15 — 2026-07-23

- `FilterOp` (`eq`/`ne`/`gt`/`gte`/`lt`/`lte`/`in_set`/`not_in_set`) plus
  `Vista::add_condition(field, op, value)` and the `TableShell::add_op_condition`
  hook — non-equality filters. The default impl routes `Eq` to `add_eq_condition`
  and returns `Unimplemented` for the richer operators, so drivers opt in per
  operator and callers fall back to local filtering otherwise. `in_set` /
  `not_in_set` carry a `ciborium::Value::Array` operand.
- `VistaCapabilities::can_filter_operators` — advertises whether a backend
  pushes operator filters into its query (vs. equality-only, handled locally).

## 0.6.14 — 2026-07-21

- `can_traverse_in_columns` — and the previously missing `can_fetch_window` —
  are readable by name via `capability_flag` and the rhai capabilities map.
- `flags::CALCULATED` doc matched to actual behavior (applied by driver
  factories via `Table::is_calculated_column`).

## 0.6.13 — 2026-07-21

- `flags::CALCULATED` (`"calculated"`) — a read-only, source-computed column
  (an implicit-reference traversal, an `expr:` script, or a lazy column).
  Consumers render it read-only and exclude it from forms and write payloads.
- `VistaCapabilities::can_traverse_in_columns` — whether a backend can lower a
  dotted column (`country.name`) into its own query. SQL and SurrealDB shells
  advertise `true`; CSV/Mongo/REST leave it `false`.

## 0.6.12 — 2026-07-20

- `ColumnSpec::expr` / `with_expr` — a server-side computed column: a Rhai
  script evaluated once at build time into a query expression (not per-row),
  so it can traverse record links or call backend functions and still
  participate in the query itself. Complements the existing per-row `lazy:`.

## 0.6.11 — 2026-07-16

- Rhai `cbor_to_dynamic` renders tagged values in their presentation form (record ids
  as `"table:id"`, datetime/UUID/decimal text) instead of degrading to unit — a data
  script now sees the same shapes the UI grid shows. Integers beyond `i64` become
  decimal strings instead of silently wrapping.

## 0.6.10 — 2026-07-16

- Live subscriptions. A driver that can push changes advertises the existing
  `VistaCapabilities::can_subscribe` and implements `TableShell::watch_vista`,
  surfaced as `Vista::watch()` → a stream of `VistaChange` (`Inserted`/`Updated`/
  `Deleted` carrying the projected row, or a coarse `Invalidated`) plus
  `Vista::can_watch()`. The default `watch_vista` refuses via the standard
  capability error, so non-watchable drivers are unaffected.

## 0.6.9 — 2026-07-15

- `vantage_vista::prelude` — one use-line for consumers: `Vista`,
  `VistaFactory`, `TableShell`, `VistaCapabilities`, `SortDirection`,
  `CborValue`.
- Config-driven lazy columns: a column spec may carry `lazy: <rhai script>`;
  the script sees the record built so far as `row` and its result becomes the
  column value, chaining in declaration order. New rhai helpers
  (`eval_lazy_expression`, `lazy_value_closure`) back the drivers' factory
  implementations.

## 0.6.8 — 2026-07-04

- `TableShell::default_error` no longer emits a `tracing::error!` for an
  `Unsupported` refusal (capability flag honestly `false`) — the error value
  already carries the full message to the caller, so it traces at DEBUG via
  the new `vantage_core::VantageError::traced_debug()`. The `Unimplemented`
  case (flag `true` but no impl — a driver bug) keeps the ERROR-level trace.

## 0.6.7 — 2026-07-02

- `TableShell::clone_shell(&self) -> Option<Box<dyn TableShell>>` — a defaulted
  (`None`) hook a driver overrides when it can be cloned cheaply, sharing the
  backing store but owning its own query state (conditions / order / search). A
  consumer builds a per-view ordered shell with `clone_shell()` → `add_order` →
  `fetch_window`, without mutating the shared original. `MockShell` implements it
  (and now serves an order-applying `fetch_window`) so it can stand in for an
  orderable, windowed driver in tests.

## 0.6.6 — 2026-07-01

### Added

- `MockShell::len()` / `is_empty()`: synchronous record count for tests/examples that grow or shrink
  the store at runtime and want to assert on its size without an async `list`.

## 0.6.5 — 2026-06-28

### Added

- `MockShell` foreign-key traversal: `with_ref_target(relation, shell)` plus a `get_ref` that
  resolves a declared reference to another in-memory store, narrowed by the parent row's id. A
  `set_fail_reads` toggle simulates a source that goes offline. Together they let tests exercise
  reference traversal and failure-tolerance end to end (used by `vantage-diorama`'s `Dio::get_ref`).

### Changed

- `Vista::get_ref` docs no longer claim "same-persistence only": persistence is the shell's concern;
  callers stay persistence-agnostic.

## 0.6.3 — unreleased

### Added

- `MockShell` mutation helpers (`set_record`, `set_field`, `remove_record`, `clear_records`):
  opt-in, interior-mutable knobs for scripting server-side dataset changes mid-test. Back
  `vantage-diorama`'s scriptable test source (refresh / reload / soft-refresh scenarios). Read-only
  `MockShell` behaviour is unchanged.

## 0.6.2 — unreleased

### Added

- `augment_source_closure(resolver, code)` and `eval_augment_source(engine, code, base, row)` (rhai
  feature): build a reusable closure that narrows a pre-built `base` Vista in place from a master
  `row`, exposing the base as `self` and the row as `row`. Backs `vantage-diorama`'s scripted
  augmentation sources — all Rhai engine assembly stays here, so consumers only flip the `rhai`
  feature. Re-exported alongside the existing conventional/fetch vocabulary.

## 0.6.1 — unreleased

- Folded the read-only Rhai data-fetch surface (formerly the standalone `vantage-data-script` crate)
  into the `rhai` feature: terminal `list`/`get_some`/`count`/`capabilities`/`columns`/`references`
  verbs plus a `run_script` runner, alongside the existing builder vocabulary. The feature now pulls
  `serde_json` + `tokio` for the sync↔async bridge.
- Added random-access pagination: `VistaCapabilities::can_fetch_window`, `Vista::fetch_window`, and
  the `TableShell::fetch_window` default.

## 0.6.0 — unreleased

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.5 — 2026-06-07

### Added

- `Vista::index_key(conditions, sort)` — a stable per-query identity string (name + normalized
  conditions + sort). Two-pass loading keys its ordered index by this, so filter/sort variants of
  the same entity get distinct indexes while sharing the name-keyed detail store.

## 0.5.4 — 2026-06-07

### Added

- Rhai-scripted reference traversal (escape hatch over the fixed foreign-key path). YAML stays the
  primary table-definition format; a per-reference Rhai script is a targeted, serializable override
  that builds the relationship's target `Vista` at traversal time. Gated behind the new optional
  `rhai` feature.
  - `Reference::build_script: Option<String>` plus `Reference::with_build_script(..)`, carrying the
    per-reference script lowered from the backend extras slot. Lazy: it only evaluates on traversal,
    so self/cyclic relations cost nothing until walked.
  - `VistaCapabilities::can_build_ref_via_script` advertises the capability, mirroring the
    `can_traverse_to_set` precedent.
  - `TableShell::register_rhai_extensions(&self, &mut rhai::Engine)` — default no-op hook backends
    override to contribute vendor vocabulary (expression syntax, `with_condition`).
  - New `rhai_conventional` module owns the engine with a _conventional, uniform_ vocabulary over
    the type-erased `Vista` (`table`, `with_id`, `add_condition_eq`, `add_order`, `add_search`,
    `set_page_size`, `get_ref`), so any datasource — even engine-less ones — supports the script
    vocabulary and only loses vendor expression syntax (graceful degradation). Exposes `RhaiVista`,
    `TargetResolver`, `register_conventional_onto`, `eval_ref_script`, and `eval_modify_script` (the
    last applies a script to an already-built vista).

## 0.5.3 — 2026-06-06

### Removed

- **Breaking:** cross-persistence traversal is no longer a `Vista` concern. Removed
  `Vista::with_foreign`, the `ForeignResolver` / `ForeignRef` types, and the internal
  `foreign_resolvers` registry. A `Vista` is now strictly single-persistence: `get_ref` routes
  contained relations to the embedded sub-`Vista` and forwards everything else to the underlying
  shell. Resolving a reference that crosses persistence boundaries is now the job of
  [`vantage-vista-factory`](https://crates.io/crates/vantage-vista-factory)'s `VistaCatalog`.

## 0.5.2 — 2026-05-31

### Added

- Contained relations surface embedded objects/arrays as a full editable sub-`Vista` via
  `build_contained_vista`. Reads project the host column into records; writes re-serialize the whole
  collection and patch the parent row through a writeback closure. Contained records can traverse
  out to real tables, and a `contained:` section is now decodable from YAML specs. See the
  [contained relations guide](https://romaninsh.github.io/vantage/new-persistence/step9-contained-relations.html).

## 0.5.1 — 2026-05-30

### Added

- **Nested insert through relations.** `insert_value` / `insert_return_id_value` now accept a record
  whose keys name a **relation** instead of a column, and sequence the writes so foreign keys are
  populated automatically: a **has-one** child (`inventory` as a map, or grouped `inventory.count` /
  `inventory.flag` keys) is inserted first and its id stamped into the parent's FK column;
  **has-many** children (`orders` as a list of maps) are inserted after the parent with the parent's
  id stamped into each child's FK column. Arbitrary depth, native (same-persistence) relations only.
  Best-effort and non-atomic — a mid-sequence failure leaves earlier writes committed. Vista does no
  field validation; the underlying table validates each record. Cross-persistence
  ([`with_foreign`](https://docs.rs/vantage-vista/0.5.1/vantage_vista/struct.Vista.html#method.with_foreign))
  relations are rejected.
- [`TableShell::get_ref_target`](https://docs.rs/vantage-vista/0.5.1/vantage_vista/trait.TableShell.html)
  and `Vista::get_ref_target` — build the **bare** (unconditioned) target of a relation, i.e. the
  table a new related row is inserted into. Default impl returns `Unimplemented`.

### Changed

- Driver factories now populate `VistaMetadata::references`, so `Vista::get_reference` carries the
  relation's `foreign_key` for code-first vistas (previously empty). Requires
  [vantage-table 0.5.4](https://docs.rs/vantage-table/0.5.4/vantage_table/).

## 0.5.0 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.4.12 — 2026-05-23

- Doc comment touch-up on
  [`TableShell`](https://docs.rs/vantage-vista/0.4.12/vantage_vista/trait.TableShell.html) — drops
  the `AnyTable` reference now that
  [vantage-table 0.5.2](https://docs.rs/vantage-table/0.5.2/vantage_table/) removes it. No code
  change.

## 0.4.11 — 2026-05-23

- Dep-pin bump on `vantage-dataset` to 0.5; tracks the `ImTable` / `ImDataSource` parametrization.
  No public API change.

## 0.4.10 — 2026-05-18

- **Breaking**: schema moves to the shell.
  [`TableShell`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html) gains
  three required methods —
  [`columns`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.columns),
  [`references`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.references),
  [`id_column`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/trait.TableShell.html#tymethod.id_column)
  — and
  [`Vista::new(name, source)`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.Vista.html#method.new)
  loses its `VistaMetadata` parameter. Driver shells store the metadata themselves and answer schema
  queries directly; `Vista` forwards every metadata accessor to the shell, and
  `Vista::get_ref_kinds` derives from `shell.references()` by default. Driver crates that wrap a
  typed `Table` are already updated.

## 0.4.9 — 2026-05-17

Stage 5 query primitives arrive at the universal surface — sort, quicksearch, and pagination on
every Vista.

- New
  [`Vista::add_order(column, dir)`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_order)
  and
  [`Vista::clear_orders`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.clear_orders)
  push a single ORDER BY clause down to the driver. Replace-semantics: calling `add_order` again
  wipes the previous one. V1 is single-column; the signature stays for when multi-column lands.
  Columns must carry the new
  [`ORDERABLE`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/flags/constant.ORDERABLE.html)
  flag; otherwise the call surfaces `Unsupported` (DynamoDB-style sort-key-only backends use this).
- New
  [`Vista::add_search(text)`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_search)
  and
  [`Vista::clear_search`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.clear_search)
  — one string fans out across the columns the driver considers searchable (typically those flagged
  [`SEARCHABLE`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/flags/constant.SEARCHABLE.html)).
  Also replace-semantics.
- New pagination triple:
  [`Vista::set_page_size(n)`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.set_page_size),
  [`Vista::fetch_page(page)`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_page)
  (offset-style, 1-based), and
  [`Vista::fetch_next(token)`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_next)
  (cursor-style; opaque driver-private token). Drivers advertise which they support — DynamoDB and
  most token-paginated REST APIs only get `fetch_next`; SQL gets all three.
- New [`SortDirection`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/enum.SortDirection.html)
  at the Vista boundary, mirroring `vantage-table`'s `SortDirection` without depending on it.
- **Breaking**:
  [`VistaCapabilities`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.VistaCapabilities.html)
  loses `paginate_kind: PaginateKind` and gains five flat booleans: `can_order`, `can_search`,
  `can_set_page_size`, `can_fetch_page`, `can_fetch_next`. The old enum collapsed the matrix; the
  new shape lets a driver advertise "yes I paginate but you can't pick the page size" or "yes
  random-access pages and forward cursor". The `PaginateKind` enum is removed from the public
  re-exports.
- Matching `TableShell` trait methods (`set_page_size`, `fetch_page`, `fetch_next`, `add_search`,
  `clear_search`, `add_order`, `clear_orders`) — all default to the capability-honest error pair
  (`Unimplemented` when the flag is `true`, `Unsupported` when `false`).
- `TableShell::default_error` no longer takes the `&Vista` parameter; drivers that override methods
  to fall back to it should drop the argument at the call site.
- [`MockShell`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/mocks/struct.MockShell.html)
  implements `add_order` / `clear_orders` / `add_search` / `clear_search` end-to-end (single-column
  sort, case-insensitive substring search across text fields) and defaults `can_order` /
  `can_search` to `true`, so consumers can exercise the new vocabulary against the mock without
  standing up a real driver.

## 0.4.8 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.7 — 2026-05-16

Row-based reference traversal arrives at the universal surface, replacing the AnyTable-bridged path.

- **Breaking**:
  [`Vista::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/struct.Vista.html#method.get_ref)
  signature is now `(relation, &Record<CborValue>)` — pass in the parent row, get back a child Vista
  narrowed by one eq-condition. Drops the subquery-based path and the deferred-fetch dance.
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref)
  gets the matching signature; the unused `vista: &Vista` parameter was dropped — shells holding a
  typed `Table` don't consult Vista metadata to traverse.
- New
  [`Vista::with_foreign(name, kind, closure)`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/struct.Vista.html#method.with_foreign)
  — cross-persistence reference declaration at the Vista layer. The closure is _stored, never
  invoked_ at registration so mutually-referencing Vistas don't recurse at construction; it fires
  lazily on `get_ref`. `kind: ReferenceKind` records cardinality so consumers can render record-card
  vs list-grid.
- New
  [`Vista::with_id(id)`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/struct.Vista.html#method.with_id)
  convenience — narrow by id, pair with `get_some_value` for the "I only know an id" workflow.
- New
  [`Vista::list_references()`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/struct.Vista.html#method.list_references)
  returns `Vec<(name, ReferenceKind)>`. Combines foreign resolvers, YAML metadata, and the wrapped
  table's typed refs surfaced via the new
  [`TableShell::get_ref_kinds`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref_kinds).
- **Breaking**: `ReferenceKind::HasForeign` is removed — the enum is `HasOne | HasMany`.
  Cross-persistence-ness is no longer encoded in the kind; it's determined at resolution time by
  whether the target Vista lives in the same driver or a different one (the inventory loader knows).
  YAML files using `kind: has_foreign` migrate to `kind: has_one` or `kind: has_many` depending on
  cardinality.
- Step 8 of the Vista integration guide gets a new "References delegate too" section plus an
  Optional-overrides walkthrough — `docs4/src/new-persistence/step8-vista-integration.md`.

## 0.4.6 — 2026-05-15

- New
  [`Vista::add_raw_condition<C>(condition: C)`](https://docs.rs/vantage-vista/0.4.6/vantage_vista/struct.Vista.html#method.add_raw_condition)
  and matching
  [`TableShell::add_raw_condition`](https://docs.rs/vantage-vista/0.4.6/vantage_vista/trait.TableShell.html#method.add_raw_condition)
  trait method (default returns `Unimplemented`). Drivers can downcast the boxed value to their own
  `T::Condition` and push it directly into the wrapped table. Used by YAML factories that need to
  inject deferred-FK eq conditions (where the value is read out of a parent record at fetch time),
  which the scalar `add_condition_eq` channel can't express.

## 0.4.5 — 2026-05-14

- New
  [`Vista::get_ref`](https://docs.rs/vantage-vista/0.4.5/vantage_vista/struct.Vista.html#method.get_ref)
  traverses a named reference and returns the related `Vista`. The driver does the work — it
  consults its wrapped typed table's `with_one` / `with_many` registry, applies the join condition,
  and wraps the result back into a `Vista` so callers stay on the universal surface.
- New
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.5/vantage_vista/trait.TableShell.html#method.get_ref)
  trait method (default returns `Unimplemented`) — drivers wrapping a typed `Table<T, E>` can
  delegate to `Table::get_ref` and the rest is automatic. The first driver opting in is
  [`vantage-api-client 0.1.4`](https://docs.rs/vantage-api-client/0.1.4/).

## 0.4.4 — 2026-05-04

- New
  [`Vista::driver()`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/struct.Vista.html#method.driver)
  returns a short label for the backing driver (`"csv"`, `"sqlite"`, `"postgres"`, `"mysql"`,
  `"mongodb"`) — handy for diagnostics and CLI output.
- New
  [`TableShell::driver_name`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/trait.TableShell.html#method.driver_name)
  trait method (default `"unknown"`) drives the above; in-tree drivers all override.

## 0.4.3 — 2026-05-04

Renames the driver-facing trait so its name describes what it actually is.

- The trait formerly known as `VistaSource` is now
  [`TableShell`](https://docs.rs/vantage-vista/0.4.3/vantage_vista/trait.TableShell.html). It wraps
  a typed `Table<T, E>` and exposes it through the CBOR/`String` boundary — "shell" reads more
  accurately than "source", which already meant something else in `TableSource`.
- The in-tree mock follows: `MockVistaSource` →
  [`MockShell`](https://docs.rs/vantage-vista/0.4.3/vantage_vista/mocks/struct.MockShell.html).
- **Breaking** for anyone naming the trait directly. Existing in-tree drivers (`vantage-csv`,
  `vantage-mongodb`) move with the rename in lock-step; downstream drivers need a one-line change at
  their `impl` site and at every `Box<dyn VistaSource>`.
- New driver-author guide at
  [Step 8: Vista Integration](https://romaninsh.github.io/vantage/new-persistence/step8-vista-integration.html)
  — distilled from the CSV and MongoDB rollouts, covering the factory split, the `column_paths`
  pattern for nested fields, the capability honesty contract, and the tests that catch the common
  mistakes.

## 0.4.2 — 2026-05-04

Conditions now delegate to the driver instead of being stashed on `Vista`.

- [`Vista::add_condition_eq`](https://docs.rs/vantage-vista/0.4.2/vantage_vista/struct.Vista.html#method.add_condition_eq)
  returns `Result<()>` and forwards to the source. The internal `eq_conditions` vec is gone — Vista
  carries no condition state.
- New
  [`TableShell::add_eq_condition`](https://docs.rs/vantage-vista/0.4.2/vantage_vista/trait.TableShell.html#method.add_eq_condition)
  trait method (default impl returns `Unimplemented`). Drivers translate `(field, CborValue)` into
  their native condition type and push it onto the wrapped table — server-side push-down is
  automatic wherever the backend supports it.
- **Breaking** for in-tree `TableShell` implementors: `add_condition_eq` now returns `Result`, so
  callers need `?` (or `.unwrap()`) at every call site. `Vista::eq_conditions()` accessor removed.
- Requires `vantage-core 0.4.1` for the new `is_unimplemented` / `is_unsupported` annotators on
  default-impl errors.

## 0.4.1 — 2026-05-03

Stage 3 — universal YAML loader.

- New
  [`VistaSpec<T, C, R>`](https://docs.rs/vantage-vista/0.4.1/vantage_vista/struct.VistaSpec.html) is
  the YAML-facing schema. Three generic parameters carry driver-specific extras at the table,
  column, and reference level (use
  [`NoExtras`](https://docs.rs/vantage-vista/0.4.1/vantage_vista/struct.NoExtras.html) when a driver
  has none). Sugar form `references: products` parses as a
  [`ReferenceSugar::Sugar`](https://docs.rs/vantage-vista/0.4.1/vantage_vista/enum.ReferenceSugar.html)
  and the full form deserialises a `ReferenceSpec`.
- [`VistaFactory`](https://docs.rs/vantage-vista/0.4.1/vantage_vista/trait.VistaFactory.html) gains
  three associated `Extras` types and a new `build_from_spec` method. The default `from_yaml` parses
  with `serde_yaml_ng` and dispatches — drivers only need to implement `build_from_spec`.
- New [`flags`](https://docs.rs/vantage-vista/0.4.1/vantage_vista/flags/index.html) module: `ID`,
  `TITLE`, `SEARCHABLE`, `MANDATORY`, `HIDDEN`. The vocabulary is open `Vec<String>`; these
  constants name the values vista's own accessors understand.
- **Breaking**: `Column::hidden: bool` is replaced by `Column::flags: Vec<String>`. Use
  `Column::with_flag`, `is_hidden`, `is_id`, `is_title` instead. `VistaMetadata::with_title_columns`
  is gone — title columns are derived from the `title` flag at runtime via
  `Vista::get_title_columns()`. Driver factories that translated `ColumnFlag::Hidden` need to call
  `with_flag(flags::HIDDEN)` instead of `Column::hidden()`.

## 0.4.0 — 2026-05-03

First release — incubating. New crate housing `Vista`, the universal, schema-bearing data handle
that drivers, scripting, UI, and agents will consume in place of `AnyTable`. This stage is
shape-only — no driver wiring, no YAML loader, no hooks; the trait surface and metadata structs land
first so downstream stages can build against a stable API.

- `Vista` — concrete struct that owns universal metadata (name, columns, references, capabilities,
  current eq-conditions) plus a boxed `TableShell` executor. Mutators: `add_column`,
  `add_reference`, `set_id_column`, `set_title_columns`, `add_condition_eq`. Purpose-bucketed
  accessors: `get_id_column`, `get_title_columns`, `get_column_names`, `get_column`,
  `get_references`, `get_reference`. Plus an inherent `get_count`.
- `TableShell` — async trait drivers implement to back a `Vista`. Methods named with the `_vista_`
  infix (`list_vista_values`, `get_vista_value`, `get_vista_some_value`, `stream_vista_values`
  (default impl wrapping `list`), `insert_vista_value`, `replace_vista_value`, `patch_vista_value`,
  `delete_vista_value`, `delete_vista_all_values`, `insert_vista_return_id_value`,
  `get_vista_count`, `capabilities`) — mirrors the `_table_` convention on `TableSource` so the
  delegation pattern is identical.
- `Vista` impls `vantage_dataset::ValueSet` / `ReadableValueSet` / `WritableValueSet` /
  `InsertableValueSet`. `Id = String, Value = ciborium::Value` matches `AnyTable`'s existing pragma
  — `IndexMap<Self::Id, …>` needs `Hash + Eq` and `ciborium::Value` has neither, so backend-native
  ids (Mongo `ObjectId`, Surreal `Thing`) stringify at the source boundary.
- `VistaCapabilities` — explicit struct with named fields (`can_count`, `can_insert`, `can_update`,
  `can_delete`, `can_subscribe`, `can_invalidate`, `paginate_kind`). UI code branches on these
  instead of probing methods.
- `Column` — vista-side display metadata only (`name`, `original_type`, `hidden`).
  `vantage_table::ColumnFlag` does not come along — driver factories translate flags into Vista's
  purpose accessors during construction.
- `Reference` + `ReferenceKind` (`HasOne` / `HasMany` / `HasForeign`) — metadata-only relation
  descriptors.
- `VistaFactory` trait — single method `from_yaml(&str) -> Result<Vista>` for the universal loader
  (stage 3). `from_table<E>(Table<DriverSource, E>)` is intentionally an inherent method on each
  driver's concrete factory rather than a trait method, to avoid a
  `vantage-vista → vantage-table → vantage-expressions → vantage-vista` dependency cycle.
- `AnyExpression` + `ExpressionLike` move here from `vantage-expressions`, which now `pub use`s
  them. The seven existing call sites (`vantage-table` x3, `vantage-live` x2, `vantage-ui` adapter,
  the `vantage-expressions` prelude) compile unchanged.
- `MockShell` — in-memory `IndexMap<String, Record<CborValue>>` source for tests. Filters
  `list_vista_values` by `Vista::eq_conditions`, auto-generates sequential string ids on
  `insert_vista_return_id_value`.
- 11 unit tests cover metadata accessors, the eq-condition list filter, and the full
  `WritableValueSet` / `InsertableValueSet` round-trip via the mock.
