# Changelog

## 6.4.0 — 2026-12-26

- Sums and averages of a duration column are durations. `TableSource::typed_aggregate` lets a driver total a column by its declared type; the default does what `get_sum_query` and the others did before, so an existing driver needs no change.
- The sum of a duration column over no rows is a zero duration, not the number 0.
- `Table::duration_columns` lists the table's columns declared as durations, and `RollupOp::total_durations` totals duration values for a driver that aggregates in memory.
- In a rule script, `where("length", "2h")` compares by length on a column declared as a duration. A rule's `where` takes no `>`; a filter does. Empty text in a rule is refused with "the value is empty; use null() to match NULL".

## 6.3.0 — 2026-12-19

- `RequestContext::with_country` and `country()` carry the country a host's trusted proxy reported for the request's address, trimmed and upper-cased. An empty value is no country.
- `RequestContext::with_ip` stores the address in canonical form, so an IPv4-mapped IPv6 address (`::ffff:203.0.113.7`) is kept as `203.0.113.7`.
- `RequestContext::with_client_headers` and `client_headers()` hold the extra header names an API lets its scripts read, beside `REQUEST_HEADER_ALLOW_LIST`. vantage-backend's `Backend::inbound` sets them, and the country, from the API file, and the setters are hidden from the docs. A script reads no other header, whatever the context holds.

## 6.2.0 — 2026-12-17

- A before-insert or Validate hook sees the id the new row gets: `BeforeCx::insert_id`, `None` when the database makes it. `BeforeCx::id` stays `None` on insert.
- `Table::prepare_insert_as(&id, &record)`: `prepare_insert` for a row inserted under a given id, for a driver that writes many rows at once.

## 6.1.0 — 2026-12-17

- A relation joined by several keys, or by a key on a target column other than its id, works in dotted columns, roll-ups and relation expressions: the correlated subquery has one condition per key (`"product"."document_id" = "plan"."product_document_id" AND "product"."locale" = "plan"."locale" AND …`). Before, `product.name`, a roll-up and a count over such a relation were refused. A NULL in a key matches nothing. A relation with one key on the target's id renders the same SQL as before.
- A dotted column on a backend with its own link path (`TableSource::traversal_path_expr`, as SurrealDB and MongoDB have) is refused when a hop isn't one key on its target's id, with ``dotted column `X`: relation `R` isn't one key on its target's id``. Each backend refuses what it can't join itself; `get_ref_as` still refuses a relation with several keys.
- A dotted column whose hop reaches a table with the same name as an enclosing one (an employee's `manager.name`, `manager.manager.name`, `department.lead.department.name`) reads that hop under its own alias (`"employee" AS "employee_hop1"`), as roll-ups do. Before, the subquery compared the row with itself and the value was always NULL. A hop to a table of another name renders the same SQL as before. A backend that can't alias a target refuses such a column, naming the relation.

## 6.0.1 — 2026-11-28

- A write refused because it falls outside the table's set (a patch of a row the set doesn't hold, a value that conflicts with the set's invariants) carries the context `outside_set` with the table's name, so a caller can tell a refusal from a failure by reading it anywhere in the error's source chain. Kinds and messages are unchanged.

## 6.0.0 — 2026-11-27

- A nested column or dotted key saved as null removes its key from the contained record, so `name` keeps no `"de_DE": null`; `""` is stored as `""`. A patch of a key the host lacks adds it, and a patch on a NULL host creates the object. All nested columns of one host still merge into one host value, written by the record's single update (read-merge-write on every backend).
- A host written whole through an unlisted contained relation (the `nested_path` sugar) keeps keys no nested column reads: `name = {en_US: "X", fr_FR: "Y"}` is stored as given, the declared keys still checked by the contained table. Before, `fr_FR` was refused with "column is not declared on this table". A listed `contains_one` / `contains_many` stays strict, and so does a dotted key.
- The Validate hooks of an insert, replace or patch see each nested column of a host being written as the merged host holds it (null where the key is gone), so a rule comparing `record.name_en` with `stored.name_en` sees the new value. Before, the record lacked the nested column and a rule's patch row showed the stored value. The nested columns are taken off again before the write.
- **Breaking:** `Table::add_spec_column`, `add_spec_columns` and `derive_from_spec` take a `&BuildContext` (vantage-vista) before the column builder, and a `lazy:` column compiles on its script host when it has one. A driver passes `env.context()` from its `BuildEnv`; a caller without a load passes `&BuildContext::default()`, which keeps the fixed host with only the date functions. `add_lazy_spec_column` is no longer public.
- `BuildEnv` carries the load's `BuildContext`: `with_context(cx)` sets it on a root environment and `context()` reads it. `nested()` and every reference target's environment copy it, so a reference target and a `base:` table compile their `lazy:` columns on the same host as the root. `BuildEnv` is `#[non_exhaustive]`; build one with `BuildEnv::root`.
- A rule's `table.where(column, value)` on an `expr:` column compares the column's expression, so `table.where("mine", true)` over an `exists()` column filters by the `EXISTS`. Before, the condition named the SELECT alias, which PostgreSQL and MySQL refuse in WHERE. `where(column, "in", values)` on an expression column is an error.
- `TableSource::is_value_condition(field, value, negate)`: a NULL-safe condition, `None` being NULL. A rule's `table.where(column, "is" | "is_not", value)` uses it; the default refuses it as unsupported, and so does an expression column.
- Nested columns: a column whose stored name (its alias) is dotted under a contained host, as `label` stored at `name.en_US`, writes into that contained record like the dotted key would. A patch or insert of `label` merges `en_US` into the stored `name` and keeps its other keys, even when `label` reads through an expression and when the projection leaves `name` out (the row read for the merge takes every contained host). Its Vista column isn't `calculated` and isn't denied as an expression column, and a rule on the host or the stored name (`name.en_US`) covers it, as a rule on `label` covers a write to `name.en_US`. A rule on `label` or `name.en_US` also covers `name` written whole: a patch is refused, and a replace keeps the stored `name`. A write giving both the host whole and a nested column is refused, as with dotted keys. A replace or upsert of `label` while a rule covers a sibling (`name.de_DE`) writes `en_US` and puts back only the ruled keys from the stored `name`.

## 5.2.1 — 2026-11-23

- A relation's `field` reads at most one row, as `first` does (none for a limit of 0). A has_one joined on a column other than the target's id with several matching rows failed the parent query on PostgreSQL and MySQL.

## 5.2.0 — 2026-11-23

- A table's id column may be an expression (`Table::id_is_expression`, `Table::id_expression`): get, patch and delete compare it, and `insert_derived_value` / `insert_return_id_value` report the id the database computes, `Existed` for a repeated record. An insert or replace that names an id on such a table is refused as unsupported.
- `TableSource::insert_table_derived_id_value`; the default refuses.
- `RelationQuery` and `Aggregate`, with `Table::with_relation_column` and `Table::relation_expression`: count, sum, min, max, avg, exists, first, join_concat, join_json and field over a narrowed, ordered relation, as a correlated subquery built when a query includes the column. Roll-ups render through it (`TableSource::rollup_expression` now calls `TableSource::relation_expression`) and may aggregate a child's expression column. A list aggregate without an order is refused.
- `TableSource::render_list_aggregate` and `TableSource::expression_condition`; the defaults refuse. `rollup_expression` requires `Self: 'static`.
- `TableRuleTarget` gives its table to `RuleTarget::native_table`.

## 5.1.0 — 2026-11-22

- Under `Priority::Essential`, a table's writes (insert, replace, upsert, patch, delete,
  delete all) retry while the source fails `Unavailable`, with `vantage_core::Backoff::ESSENTIAL`
  between attempts, until the caller drops the future. Other errors, background writes, writes
  inside a transaction and generated-id inserts make one attempt.
- An insert retried after an `Unavailable` failure that then comes back `Existed` reports
  `Created`: the earlier attempt landed, so after-insert hooks run once.
- A retried delete on a table with before-delete hooks re-reads the row first. A row that is gone
  was deleted by the earlier attempt; a row still there, possibly a new one under the same id,
  goes through the before-delete hooks again, and the after-delete hooks get it.
- `MockTableSource` gains `with_unavailable_writes(n)`, `with_lost_write_replies(n)`,
  `write_attempts()` and `with_transaction(tx)`.
- Requires vantage-core 1.5.0.

## 5.0.0 — 2026-11-22

- **Breaking:** `TableSource::insert_table_value` returns `Inserted<Self::Value>`. A backend
  returns `Created` with the row as stored, `Existed` with the stored row when the id is already
  in the set, or `Accepted` when it confirms later. `Table`'s `insert_value` passes it through;
  use `.into_record()` where a `Record` was expected.
- After-insert hooks no longer run on `Existed`: nothing was written. On `Accepted` they run with
  the row as sent.
- `WritableDataSet::insert` on a `Table` returns the entity as given when the backend answers
  `Accepted`.
- The mock `TableSource` reports `Created` and `Existed`.
- Requires vantage-dataset 2.0.0, vantage-vista 3.0.0.

## 4.2.0 — 2026-11-20

- Every insert, replace and patch that touches a contained relation's host column goes through the
  contained table, after the parent's Normalize and Populate hooks (so a host value a hook sets is
  checked too): its hooks, its column check and its typing, with no read or write. A whole value
  (`lines: [...]`, `address: {...}`) replaces what is stored and `null` clears it, and needs no
  read of the row; a dotted key into a `contains_one` (`address.city`) is checked alone and merged
  into the stored record, so fields stored beside it stay, and the contained table's update hooks
  get that stored record under the host row's id. A field the contained table doesn't declare is
  refused with Forbidden; so is a dotted key into a `contains_many`. Before, any value written to
  the host column was stored as it came. A dotted patch reads, merges and writes the whole host
  back, so a concurrent change to another field of the same record can be lost.
- New `TableSource::contained_records` and `contained_host` decode and encode a host column's
  value. Both default to refusing the write, so a backend without them never stores an unchecked
  host value.
- The root of a column's stored name is no longer a declared column: with `city` stored at
  `address.city`, a write keyed `address` fails with Forbidden. Before, it passed, and on SQL wrote
  an `address` column the table never declared. The full stored name and a contained relation's
  host column are still declared.
- A column rule (`deny_column`) answers for every spelling of a write to its column: the column's
  stored name (`address.city` for `city`) and a dotted key under a contained host (`address.city`
  writes `address`) are refused on patch and dropped on replace like the column itself. A contained
  record takes an `id` only when its table declares one.
- `ContainedRelation::unlisted` keeps a relation out of the table's vista references while it still
  checks writes (a driver's sugar); `Table::with_contained` declares a relation built that way.

## 4.1.0 — 2026-11-19

- A write (insert, replace, patch, upsert) may only name columns the table declares, plus the id,
  a column's stored name (`fullName` for `full_name`) and the top of a declared nested path
  (`place` for `place.venue_id`). Anything else fails with Forbidden "column is not declared on
  this table", and that includes a key a Normalize or Populate hook sets. Before, an undeclared key
  went to the database as a column name: `{"is_admin": 1}` wrote a column the entity left out, and
  `{"Salary": 1}` wrote `salary` on MySQL and SQLite past a read-only rule on `salary`. A table
  that declares no columns now takes no values. Expression and imported columns still count as
  declared and are still dropped from a row read and saved back.

## 4.0.2 — 2026-11-19

- Docs: `replace_table_value` must write only the row with its id; a statement that updates or
  deletes a row clashing on another UNIQUE column (`INSERT OR REPLACE`, `ON DUPLICATE KEY UPDATE`)
  breaks the contract.

## 4.0.1 — 2026-11-17

- Fix: a patch of a row the set doesn't hold is refused as not found before the before-update
  hooks run. Before, the hooks saw the patch with no stored row, and their error hid the real
  reason.
- Fix: a dotted column to a computed column of the target (`client.label` where `label` is an
  expression column) renders the target's expression in the correlated subquery. A backend
  with a native traversal path (SurrealDB) can't read one value that way, so there it fails at
  `with_active_columns`, naming the column. Before, an expression column without a column
  definition was refused as unknown.

## 4.0.0 — 2026-11-16

Roll-up columns are query-time callbacks: `with_rollup` stores an ordinary expression callback
that runs when a query is built and only when the column is active. Building a table no longer
builds its related tables.

Breaking:

- `ExpressionFn<T>` returns `Result<Expression>`. `with_expression` keeps its signature;
  `with_try_expression` takes a fallible closure.
- `TableSource::rollup_expression` takes the roll-up's own column name.
- `SelectSource` gains `Aliased { name, alias }`.
- `with_rollup` errors at build only for an unknown relation, a relation that is not has-many or
  has several keys, and an op missing its column. An unknown or computed child column, a
  paginated target and a backend refusal come from `try_select` and `check_expressions`.

Added:

- `try_select`, `try_get_column_expr`, `try_expression_column`, `try_column_expr_of`,
  `try_select_only`: the fallible forms. `select()` and `get_column_expr()` panic with the named
  error when a callback fails.
- `check_expressions()` runs each active expression callback once; factories call it on the
  finished root table so a bad roll-up fails the load.
- A failed callback's error carries `EXPRESSION_COLUMN` and `EXPRESSION_TABLE`.
- A roll-up over the table's own relation aggregates a different column correctly: the child is
  aliased `<table>_rollup` inside the subquery. A column rolling up itself is the error
  "a roll-up column can't aggregate itself".
- `rollup_target`, `correlate_ref_target`, `is_active_column`, `TableSourceSpec::aliased`.

## 3.8.1 — 2026-11-13

- A derived spec whose `id_column` names a different column takes `auto` from that column's own
  flag, so a derived table over an `auto` id keeps it.
- `set_id_field` clears the auto id when it names a different column, so a derived table that
  switches id doesn't mark the new one auto.

## 3.8.0 — 2026-11-13

- `Table::set_spec_id(id, &columns)`: like `set_spec_id_field`, and also marks the table's id
  `auto` when that id's spec column carries `ColumnFlag::Auto`. SQL, SurrealDB and MongoDB spec
  factories use it.
- Fix (VAN-389): a YAML id column flagged `auto` never reached the Vista, so a scripted insert
  without an id was refused for a numeric id column.
- `Table::derive_from` keeps the source's auto id; `derive_from_spec` drops it when the spec's
  `id_column` names a different column.

## 3.7.0 — 2026-11-11

- `TableSource::coerce_column_value(table, column, value) -> Result<Value>`, next to
  `coerce_reference_value`. A driver types a written value by the column's declared type; the
  default is identity, so external drivers compile unchanged. It runs for declared, non-id
  columns on insert (`prepare_insert`), `replace_over` and `patch_value`, after the Normalize and
  Populate hooks and the computed-column strip and before the Validate hooks and invariants, so
  Validate hooks see typed values. It must be idempotent. A value that does not fit is
  `ErrorKind::InvalidValue` and nothing is written.
- Invariants are typed too: an invariant on a declared column goes through
  `coerce_column_value` before it is compared or stamped, so `age = "5"` on an integer column no
  longer conflicts with `5`, and `conform` stamps the typed value into an absent column.
- Behaviour change: Validate hooks now run after imported and expression columns are stripped
  from the record, so a Validate hook that read a computed column no longer sees it. Read it in a
  Normalize or Populate hook instead.
- `Table::has_one_target(column)` and a defaulted `Reference::has_one_target`: the real table a
  has-one column links to, which a driver uses to write a record link. `HasOne` builds its target
  once and caches the name.
- `SchemaMismatch { table, column, declared, stored, hint }`: a struct for a driver to report a
  column whose declared type disagrees with the stored schema. It is `#[non_exhaustive]`; build
  one with `SchemaMismatch::new`.
- `MockTableSource::with_column_coercion` stands in for a typing driver in tests.
- Fix: a spec reference declared with `keys:` registers that join (`with_spec_references` used
  to drop it and join the relation's name to the parent id, so a roll-up over it read 0). New
  `try_with_many_keyed` / `try_with_one_keyed`, `HasMany::with_keys` / `HasOne::with_keys` and
  `Table::ref_keys`. A roll-up, a correlated or `IN` subquery, or an implicit-reference hop over a
  relation joined by more than one key is refused; row traversal applies every key.
- Requires vantage-core 1.3.0.

## 3.6.0 — 2026-11-10

- `WriteContext::with_request` carries a `RequestContext` to the write hooks: the `Transport`
  (`ws`, `rest`, `mcp`, `internal`), the client ip, headers and cookies. `header()` matches names
  case-insensitively, `cookie()` exactly. `REQUEST_HEADER_ALLOW_LIST` names the five headers a
  host should copy. Header and cookie values print as `***` in `Debug`.

## 3.5.0 — 2026-11-07

- `Hook::AfterLoad` rewrites each row a list, get, get-some or stream returns, before the lazy
  expressions (`LoadCx`, `after_load_hook`, `after_load_hook_sync`). Counts, aggregates,
  conditions and order still use the stored values. `Table::finish_read` runs the hooks and the
  lazy expressions on a row, for shells that read the data source directly. The entity
  `Table::stream()` runs the lazy expressions too, as `list()` and `get()` do; before, an entity
  that needed a lazy field failed to convert there.
- `Table::upsert_value` inserts a row the set doesn't hold and replaces one it does, so the insert
  hooks (the id generator, timestamps) run only on a new row and the update hooks see `stored`. A
  table without insert or update hooks replaces in one write, as before.
- On a table with a `BeforeDelete` hook, `delete_all` now deletes row by row, where before it was
  one statement that skipped the row hooks. It runs the `BeforeDelete` hooks on every row of the
  set first, then deletes each row and runs its `AfterDelete` hooks, so a soft-delete hook
  (`HookReturn::Handled`) and per-row `AfterDelete` hooks now take part in `delete_all`.
  `BeforeDeleteAll` / `AfterDeleteAll` still run once. A refusal deletes nothing, except that a
  `Handled` hook on an earlier row has already done its own write, outside any transaction. The
  set is the conditioned one, whole: a pagination window doesn't limit it. Without a
  `BeforeDelete` hook it stays one statement.
- Update, patch and delete hooks get `stored` (and the delete row) as stored: the write path reads
  it without the `AfterLoad` hooks and lazy expressions. Before, hooks saw the rewritten row, and
  a replace wrote the `AfterLoad` values of read-only columns back to the database.
- `upsert_value` with hooks reads the row through the set, so it needs read access, and a row
  outside the table's conditions takes the insert path.
- The default `rollup_expression` refuses a self-referencing relation
  (`employee.with_many("reports", "manager_id", employee)`) with `Unsupported`: its unaliased
  subquery would compare the inner row with itself and give wrong numbers.
- Roll-up columns: `Table::with_rollup(name, relation, op, column, condition)` adds a read-only
  column holding `RollupOp::{Count, Sum, Min, Max, Avg}` over a has_many relation's rows, narrowed
  by an optional child condition. The backend renders it through
  `TableSource::rollup_expression`, whose default is a correlated subquery built from
  `get_subquery_erased` and the new `Table::aggregate_query`. Over no rows, count and sum read 0
  (the sum is wrapped in `COALESCE(…, 0)`), min, max and avg read null. An unknown relation or
  column, or a backend that refuses, is an error from `with_rollup`.
- `get_min_query`, `get_max_query` and `get_avg_query`, next to `get_sum_query`. Requires
  vantage-expressions 1.3.0 (`Selectable::as_avg`).
- `TableSource::try_related_correlated_condition`, a fallible sibling of
  `related_correlated_condition` (unchanged). `get_subquery_as`, `get_subquery_erased` and the
  roll-up default call it. Its default calls `related_correlated_condition` on a source that
  `supports_traversal`, and is an `Unsupported` error on any other, so on CSV or REST they now
  fail cleanly instead of panicking (MongoDB overrides it to refuse). Non-breaking: an
  out-of-tree source that overrides only `related_correlated_condition` and says
  `supports_traversal` keeps its subqueries and dotted columns. `MockTableSource` implements both.
- `with_rollup` refuses a relation that isn't a has_many, and a has_many whose target has
  pagination (a window would aggregate one page, and past the first page skip the aggregate's
  only row). `aggregate_query` refuses a computed column (an expression, lazy or imported one),
  which it would read as the stored field of the same name.

## 3.4.1 — 2026-11-04

- A dotted column whose relation leads back to its own table (`manager.name` on `employee`), or
  two tables whose dotted columns read each other, no longer rebuilds the tables until the stack
  overflows. The target built to look a dotted column up leaves out its own dotted columns:
  nothing traverses them there. A real traversal still builds the full table.
- `Orderable::All` flags an imported column `orderable` only when it is projected: one added by
  `with_imported_column` outside a `with_active_columns` set has no alias to order by.

## 3.4.0 — 2026-11-01

- Requires vantage-vista 2.8.0.
- `delete_all` checks a `DeleteAll` denial as well as `Delete`, so a rule can refuse bulk delete
  while single deletes go through.

## 3.3.0 — 2026-11-01

- Requires vantage-vista 2.7.0.
- `Table::deny`, `Table::deny_column` and `Table::denials`: write denials a rule puts on the table.
  A denied insert, replace, patch, delete or `delete_all` (under `Delete`) is refused `Forbidden`,
  naming the rule. A patch that sets a denied column is refused; a replace keeps its stored value.
  With `Insert` denied, a replace of a missing row is refused.
- `vista_metadata()` carries the denials, with expression and lazy columns denied as
  `"expression column"`, so the vista refuses what the table would.

## 3.2.1 — 2026-11-01

- Requires vantage-core 1.2.0.
- Expression and lazy columns no longer reach stored data: insert and replace drop them, and a
  patch that sets one is refused with `ErrorKind::Forbidden` naming the column (VAN-460). One a
  before-update hook sets is dropped before the write.

## 3.2.0 — 2026-10-29

- Requires vantage-vista 2.4.0.
- `Table::with_data_source` rebuilds a table on another data source. `TableSource::transaction()`
  reports the `Transaction` a data source is in, and `without_transaction()` gives the same data
  source back on its pool (by default `None` and a clone). `Table::set_lock` makes the table's
  reads lock rows.
- After-hooks of writes made inside a transaction run after commit, under the writer's
  `WriteContext`, and are dropped on rollback.

## 3.1.1 — 2026-10-26

- Tests of one behaviour are folded into one test each (entity reads, insert, save and replace,
  delete, column specs, narrowing conditions, search, set writes, generated ids) and tests another
  test already covers are dropped: 282 tests become 262 with the same coverage. No API or behaviour
  change.

## 3.1.0 — 2026-10-25

- Requires vantage-vista 2.2.0.
- `IdGenerator` now lives in vantage-vista and is re-exported at the same path, together with
  `ShortId`. It gains `IdGenerator::Short` (built with `IdGenerator::short(length, alphabet)`) and
  `IdGenerator::Fallible` (built with `IdGenerator::fallible`). It is now `#[non_exhaustive]`, so
  a `match` on it needs a wildcard arm. `with_generated_id` fails the insert when a fallible
  generator fails.

## 3.0.0 — 2026-10-18

### Breaking changes

- Hooks take one context struct: `BeforeCx { record, id, stored, patch, context, table }`,
  `AfterCx { id, record, before, context, table }`, `DeleteCx { id, record, context, table }`.
  Upgrade: a closure over
  `(rec, table)` becomes one over `cx` and reads `cx.record` / `cx.table`; wrap it in
  `before_hook`, `after_hook` or `before_delete_hook` so the closure's lifetimes infer.
- `Hook` gains `BeforeSelect`, `BeforeDeleteAll` and `AfterDeleteAll`, and is now
  `#[non_exhaustive]`: a `match` on it needs a wildcard arm. The hook context structs,
  `InjectCx`, `BuildKind` and `WriteContext` are `#[non_exhaustive]` too, so later fields and
  variants aren't breaking: destructure a `cx` with `..`.
- The `Reference` trait's `build_target` and `build_target_erased` return `Result`. A spec
  reference whose target has no spec, or fails to build, is a traversal error instead of a
  column-less table.
- `Table::with_spec_references(spec, env, build)` takes a `&BuildEnv` in place of the resolver,
  and `SpecTableBuilder` is `fn(&S, T, &BuildEnv<S, T>)`.

### Other changes

- `WriteContext` (`new()`, `with_principal`, `with_group`; `principal` and `group` readable) with
  `scope(fut)` and `current()`: who is writing, handed to every hook as `cx.context`.
- After-update hooks get `cx.before`, the row as it was. The row is read only when such hooks
  exist.
- `delete_all` runs `BeforeDeleteAll` / `AfterDeleteAll` once for the set; an error from the
  before hook cancels it. Per-row delete hooks still don't run.
- `Hook::BeforeSelect` refuses reads (list, get, stream, count, aggregates) by returning `Err`;
  `Table::check_read` runs it for shells that read the source directly.
- `TableSource::in_values_condition`, `describe_condition` and `condition_column`, all defaulted;
  `conditions::condition_column_of` reads the column a `col <op> value` expression narrows to
  values. A negation (`!=`, `<>`, `NOT IN`, `NOT LIKE`) or a right side that isn't a value, a
  value list or a subquery (`col = other_col`, `col = 7 OR 1 = 1`) reads as `None`.
- `try_with_one` / `try_with_many` (and `HasOne::try_new` / `HasMany::try_new`): relations whose
  target build can fail. Their metadata target is the declared name, read without running the
  build, so a metadata snapshot runs no target build and no injector.
- The build injector: `TableInjector`, `InjectCx`, `BuildKind`, `BuildEnv`, `BuildTrail`. A
  nested build that re-enters a key is an error naming the cycle.
- `Table::remove_column(name)` takes a stored, expression, lazy or computed column out of the
  table, along with its active-column and title entries, so it is neither selected nor shown.
  Invariants and conditions on it stay (inserts are still stamped), and references keep their
  foreign key. Removing the id column or an unknown column is an error.
- `before_hook_sync` and `before_delete_hook_sync` build before-write and before-delete hooks
  from synchronous closures over `(record, context)` and `(id, context)`; `before_hook_sync_cx`
  takes a closure over the whole `BeforeCx`. An `Err` refuses the write; a delete hook's `Ok`
  proceeds.
- `BeforeCx` has `id` and `stored`: on replace and patch, the row's id and the row as the set
  holds it, read once before the before-update hooks and shared with the after-update hooks'
  `before`. Both are `None` on insert, and `stored` is `None` when the set doesn't hold the row.
  The row is read only when update hooks exist, so a refusing `BeforeSelect` now also refuses an
  update that has only before-update hooks. `BeforeCx::patch` is true on a patch, whose `record`
  holds only the patched fields; a replace's `record` is the whole new row.
- `rhai` feature: `rule::TableRuleTarget` (with `RuleCodec`) is the table a vantage-vista
  `RuleHandle` narrows. `where` takes `eq` and `in`; other operators are an error naming them.
  Hooks register in `Phase::Validate`. On a patch the script sees the full row (the stored row
  with the patched fields on top); on an insert or a replace, exactly the record written. An
  update or save hook also gets the stored row (`RuleHookInput::Update`), and a delete hook the
  id and the stored row.
  `into_table` returns the table as the rule left it.

## 2.0.1 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`, tests that covered nothing
  another test didn't are dropped, and public behaviour the docs promise but nothing tested gets a
  test. No API or behaviour change.

## 2.0.0 — 2026-10-14

### Breaking changes

- `ContainedRelation::new(name, host, kind, id_column, build)` is
  `ContainedRelation::one(name, host, build)` or `ContainedRelation::many(name, host, id_column,
  build)`. `ContainedRelation::kind()` returns `vantage_vista::ReferenceKind`, `spec()` is
  `reference()`, and `Table::vista_contained` returns `Vec<vantage_vista::Reference>`.
- The `Reference` trait's `cardinality()`, `foreign_key()` and `target_type_name()` are replaced
  by `vista_reference(name, target, source_id)` and `target_table_name(data_source)`. There is no
  `Cardinality` type. `ref_cardinality`, `ref_foreign_key` and `ref_kinds` keep their signatures.
- `mocks` and `prelude::MockTableSource` are behind the `mocks` feature; `MockReference` is
  test-only; the unused `mockall` dependency is gone.
- `Table::with_spec_references` takes the whole `&VistaSpec` and returns `Result<Self>`. It also
  registers column-level `references:` sugar (`col: { references: t }` is a has-one named `col`),
  so the spec path names its own targets.
- `Table::get_contained_ref` takes `parent: Option<(&Record, Id)>`; `None` gives the bare target.
- `Table::temp_remove_condition` on a handle with no condition is an `is_not_found()` error.
- A typed relation's `Reference.target` is its built target's table name, not the Rust type name,
  so `catalog.vista(&reference.target)` finds it.
- `vista_metadata` always carries `Hidden`, `Label` and `RequestParam`; with `column_flags`, every
  typed flag maps through `ColumnFlag::to_vista()` (`IdField` → `Id`, `Indexed` →
  `Other("indexed")`, …).
- `Column::from_spec` carries the YAML `mandatory`, `hidden`, `searchable`, `indexed`, `label`
  and `request_param` flags onto the typed column.
- `TableSource::search_table_condition` impls read `Table::search_columns()`.

### Other changes

- `ColumnFlag::RequestParam` and `Table::row_fields()`: the declared columns minus request
  params.
- `table::retain_matching(rows, wanted, row_fields, eq)`: the in-memory equality filter over
  fetched rows.
- `Table::traverse_erased(reference, row, wrap)`: build, wrap and narrow a traversal target.
- `table::spec::spec_references(spec, source_id)`: every join a spec declares, as vista
  references.
- `Table::replace_temp_condition(old, new)`: swap a temporary condition in one call.
- `Table::search_columns`: the columns flagged `Searchable`, or every column when none is. The
  mock table source searches them.
- `Table::vista_columns` builds through the same column mapping as `vista_metadata`.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 1.3.0 — 2026-10-10

- `Table::prepare_insert` and `Table::finish_insert`, the building blocks for bulk insert;
  `insert_value` uses them.
- Docs no longer list MongoDB as unable to lower traversal.

## 1.2.1 — 2026-10-07

- `MockTableSource` `list` and `count` honour the table's literal conditions and `search_table_condition`; other conditions fail as `Unsupported`.
- `literal_equality` rejects a quoted empty identifier.
- Count-shape error carries the result in a `result` context key instead of the message.

## 1.2.0 — 2026-10-05

- `Table::add_condition` of a literal `column = value` registers a set invariant (inserts fill it).
- `TableSource::condition_equality` and `TableSource::can_confine_writes`; the by-id write methods
  document the confined, idempotent contract.
- `conditions::literal_equality` recognises `column = value` expressions.
- `MockTableSource` follows the write contract (it used to fail loudly on duplicate inserts and
  missing deletes); `without_confined_writes()` makes it refuse.
- **Breaking:** patch no longer fills invariant columns. A patch through a `with_id` or a
  traversed table wrote the id or the foreign key into every patch; it now writes only the
  given fields, and a conflicting or null invariant value is `Conflict`.
- Invariant conflicts are `ErrorKind::Conflict`.
- `Table::with_auto_id()` flags the id column `auto` in Vista metadata.
- A delete with delete hooks on a row outside the set (or missing) runs no hooks and deletes
  nothing; it used to skip the hooks but still delete.
- `MockTableSource` implements `eq_value_condition`.
- **Breaking:** a by-id write through a conditioned table is refused (`Unsupported`) when the source
  doesn't report `can_confine_writes`.

## 1.1.1 — 2026-10-04

- Spec lowering for driver factories: `Column::from_spec`, `Table::add_spec_column(s)`,
  `set_spec_id_field`, `with_spec_references`, `derive_from_spec`.
- `Table::vista_metadata(VistaMetadataOptions)` builds a driver's `VistaMetadata`.
- `Table::id_field_name()`: the id column's name, or `"id"`.
- Depends on `vantage-vista` 1.1.1.

## 1.1.0 — 2026-10-03

- `Table::add_computed_column` / `computed_columns`: carries Vista computed columns for driver
  factories. A computed column replaces a stored one of the same name.
- `Table::add_lazy_spec_column(&col_spec, name)` registers a spec `lazy:` column as computed.
- Depends on `vantage-vista` 1.1.0.

## 1.0.0 — 2026-10-03

- Stable release. The API hasn't changed since 2026-08-22 (6 weeks); no code changes.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-vista` 1.0.0.

## 0.6.17 — 2026-08-22

- `TableSource::delete_table_all_values` documents that implementations must
  honour `table.conditions()`. Four backends had built the statement from the
  table name alone and truncated conditioned tables; the one-line doc it
  replaces did not say otherwise.

## 0.6.16 — 2026-08-12

- **Bug fix:** `get_ref_target_erased` replaces the typed
  `get_ref_target::<E2>`, which is removed. The typed form downcast the
  relation's target to the entity type the caller named, so a relation declared
  with a constructor that returns a typed table (`with_one("b", "b_id",
  BEntity::table)`) failed with "Failed to downcast related table". The
  traversal site cannot know the target's entity type, so the bare target is
  always erased now.
- `with_imported_column` / `add_imported_column` bring a column in over a
  dotted traversal of a related record. Additive: the projection keeps every
  column it already had, so importing one field no longer narrows the query.
- `with_title_column` takes a pre-built column and marks it as the display
  title, for callers that need flags (searchable, mandatory) on a title column
  — `with_title_column_of` builds one by name as before.

## 0.6.14 — 2026-07-22

- New `TableSource::coerce_reference_value` hook (default: identity). Reference
  traversal (`HasOne`/`HasMany::resolve_from_row`) now passes the join value
  read from the parent row through it before building the narrowing
  eq-condition and the target's insert invariant, so backends with a native id
  type can normalize string-form ids that round-tripped through JSON or a
  script.

## 0.6.13 — 2026-07-21

- Implicit-references review fixes: the generated-id insert path
  (`insert_return_id_value`, which typed-entity inserts funnel through) strips
  imported columns like the other write paths; a `patch` naming an imported
  column is rejected with an explicit read-only error instead of silently
  no-opping; expression-only columns (registered via `with_expression` with no
  column def) can be named in an active set.
- `traversal_path_expr` receives each hop's foreign-key/link *field* (not the
  relation's registry name), so a relation named differently from its link
  column still lowers correctly on native-path backends.
- New `Table::is_imported_column` / `is_calculated_column` accessors let driver
  factories flag computed columns `calculated` in vista metadata.

## 0.6.12 — 2026-07-21

- `Table::with_active_columns(&["id", "client.name", "client.bakery.name"])` —
  **implicit references**. A plain name restricts projection to that column; a
  dotted name traverses declared `has_one` relations and imports the target's
  field as a read-only column aliased under the literal dotted name. Recursion
  is supported (`a.b.c`). Everything is validated when the table is built:
  unknown column/relation, a `has_many` hop, or a backend without traversal
  support are all build-time errors, never fetch-time surprises. SQL backends
  lower each hop into a nested correlated scalar subquery; a backend may
  override the new `TableSource::traversal_path_expr` hook to emit a native path
  instead (SurrealDB does). Imported columns are stripped from insert/replace/
  patch payloads so a read-modify-save round-trip never persists them.
- New `TableSource::supports_traversal` / `traversal_path_expr` hooks (default
  `false` / `None`); `Table::select_expression` extracted from `select_column`
  so a traversal expression can nest.

## 0.6.11 — 2026-07-20

- `Table::apply_lazy_expressions` is public — a driver shell that bypasses
  the `list_values` read path (e.g. a REST shell's windowed fetch) can now
  apply `lazy:` columns to the rows it fetches directly.

## 0.6.10 — 2026-07-15

- `Table::with_lazy_expression(name, callback)` — a column computed in Rust on
  each *returned* record, after the source answers. Callbacks apply in
  declaration order and each borrows the record as built so far, so one
  expensive fetch (a file's contents) can feed several cheap derived columns
  declared after it. Lazy columns register in the table's schema and apply on
  the list/get/stream read paths (raw-record and entity forms), but are never
  projected into source queries — no conditions, ordering, or pushdown.

## 0.6.9 — 2026-06-28

- `Table::with_text_id()` marks the id column as a text/string key so SQL backends do not
  numerically coerce it. Without it the Postgres backend binds an all-digit id like `"121"` as
  `bigint`, which fails against a `TEXT` id column; the flag keeps such ids bound as text. Defaults
  off, so the integer-id convention other models rely on is unchanged. Read back via
  `Table::id_is_text()`.

## 0.6.8 — 2026-06-26

- `Table::with_generated_id(IdGenerator)` mints a record's id on insert when the backend does not
  (a bare SQL `PRIMARY KEY` with no `DEFAULT`, a client-keyed REST resource). `IdGenerator` offers
  `UuidV7` (time-ordered, index-friendly — the recommended default), `UuidV4`, and `Custom` for any
  other scheme. Built on a `before_insert` hook: it fills the id only when the record carries none
  (absent or null) and only on insert — `patch`/`replace`/`update`/`upsert` never touch the id, and
  a caller-supplied id is always kept, so generation stays idempotent.
- `Table::with_timestamps()` / `with_audit(Timestamps)` stamp audit columns from the wall clock:
  `created_at` once on insert (only if the caller left it empty), `updated_at` on every write. Values
  are RFC 3339 UTC strings; column names are overridable via `Timestamps`. Built on the same
  before-write hooks, so a nullable `TEXT` column is all the backend needs.

## 0.6.7 — 2026-06-25

- Lifecycle hooks on `Table`, registered with `Table::with_hook(Hook::…)`. The `Hook` enum carries
  a placement-specific async closure: `BeforeInsert`/`BeforeUpdate`/`BeforeSave` (and `After*`) run
  on the record around a write; `BeforeDelete`/`AfterDelete` run around a delete. Before-write hooks
  run ahead of invariant enforcement, ordered by `Phase` (`Normalize` → `Populate` → `Validate`,
  then registration order), and may mutate the record (audit stamps, normalization) or return an
  error to cancel the write. `BeforeDelete` may instead return `HookReturn::Handled` to take over —
  e.g. a soft-delete that patches a marker and skips the real `DELETE`. After-commit hooks fire for
  side-effects (the delete hook receives the row's former contents). Hooks receive the
  entity-erased table for relation/datasource access. Both the typed-entity and raw-record write
  paths fire them; `delete_all` does not.

## 0.6.6 — 2026-06-25

- `ActiveEntity::get_ref::<E2>("rel")` and `ActiveRecord::get_ref::<E2>("rel")` (via the new
  `GetRefExt` trait): traverse a relation from a loaded record, the record-level equivalent of
  `Table::get_ref_from_row`. For the typed `ActiveEntity` the entity's id is injected into the row
  before traversal so has-many relations resolve; the untyped `ActiveRecord` already holds the raw
  row and forwards directly.
- An equality scope is a set **invariant**: a table narrowed by a literal `column = value` (via
  `with_id` or `Reference::resolve_from_row`) carries that value as an invariant, so every row
  written into the set conforms to it (e.g. a has-many child carries its parent's foreign key). Only
  plain `column = value` scopes register an invariant — expression conditions do not. Enforcement is
  generic across all backends on insert/replace/patch: a column left null/absent is filled, a
  matching value is kept, and a conflicting value is rejected with an error. `Table::add_invariant`
  / `with_invariant` / `invariants` register and read them; the `InvariantValue` value trait
  supplies the null check and equality each backend needs.

## 0.6.5 — 2026-06-24

- Docs: `ExpressionFn`'s doc comment no longer intra-doc-links to the private `Table::as_entity_erased`,
  which broke `cargo doc -D warnings` (and docs.rs) under `rustdoc::private_intra_doc_links`. No API change.

## 0.6.4 — 2026-06-21

- `Pagination::window(offset, limit)` for random-access `[offset, offset + limit)` windows whose
  offset need not be a multiple of the page size (`skip()` returns the offset verbatim). Backs
  `Vista::fetch_window` on offset/limit-addressable drivers.
- `with_expression` computed columns now survive `into_entity` (and therefore reference traversal
  that erases the entity to `EmptyEntity`, such as `get_ref_from_row`). Previously `into_entity`
  dropped all expressions, so computed aggregates were present on a top-level table but silently
  missing from its nested/drilldown rows. `ExpressionFn` is now stored entity-erased; `with_expression`
  adapts the caller's `Fn(&Table<T, E>)` into it. Fixes the `get_ref_from_row` doc claim that
  expressions are preserved.

## 0.6.3 — 2026-06-18

- Added `ColumnFlag::Label` — hints a column is better shown as a small status tag attached to the
  record's title than as its own column (e.g. a status/state field with a per-value color map).

## 0.6.2 — 2026-06-17

- Internal dependency realignment for the coordinated 0.6 release; no public API changes.

## 0.6.1 — 2026-06-13

- Documented the contract for `TableSource::search_table_condition`: search is a server-side
  capability, and backends that cannot search must surface an `Unsupported` error when the
  condition resolves — never a silent match-all, never a panic.

## 0.6.0 — 2026-06-10

- `get_count_via_query` now unwraps single-element arrays (`[{"count": N}]`), matching how
  SQL/Surreal count queries commonly return results.
- Unrecognized result shapes are now surfaced as errors instead of silently returning 0.

## 0.5.7 — 2026-06-06

### Changed

- Docs only: reference-traversal documentation now points to
  [`vantage-vista-factory`](https://crates.io/crates/vantage-vista-factory)'s `VistaCatalog` for
  cross-persistence traversal. No functional or API change.

## 0.5.6 — 2026-06-02

### Added

- A table can now be sourced from an arbitrary sub-`SELECT`, not just a named table.
  [`Table::from_select(ds, alias, select)`](https://docs.rs/vantage-table/0.5.6/vantage_table/table/struct.Table.html)
  builds a derived table that renders `FROM (<select>) AS <alias>`.
- [`SelectSource<S>`](https://docs.rs/vantage-table/0.5.6/vantage_table/source/enum.SelectSource.html)
  — the source enum (`Name` or `Query { select, alias }`) that SQL/SurrealDB backends use for their
  new `TableSource::Source` associated type. Other backends keep `String`.

### Changed

- `TableSource` gains a required `type Source: TableSourceSpec`. Built-in backends are updated;
  out-of-tree `TableSource` impls must add the associated type (use `String` for a plain named
  source).

## 0.5.5 — 2026-05-31

### Added

- `Table::with_contained_one` / `with_contained_many` — declare an embedded object/array column as a
  contained relation, surfaced through Vista as an editable sub-table. The closure builds the
  contained record's schema, reusing the normal `Table` column machinery.
- `Table::get_contained_ref` — the generic, driver-agnostic resolution of a contained relation from
  a parent row (each backend supplies only its host-column encode/decode pair).
- `Table::with_contained_specs` — lowers a YAML `contained:` section into the same registrations,
  reusing the driver's existing column builder.
- `ContainedRelation<T>`, plus `Table::vista_contained()` / `contained_relation()` for driver
  factories. See the
  [contained relations guide](https://romaninsh.github.io/vantage/new-persistence/step9-contained-relations.html).

## 0.5.4 — 2026-05-30

Support for [vantage-vista 0.5.1](https://docs.rs/vantage-vista/0.5.1/vantage_vista/)'s nested
insert.

### Added

- `Table::get_ref_target::<E2>(relation)` — builds a relation's target table with **no** join
  condition (the bare table a new related row is inserted into), complementing the row-conditioned
  `get_ref_from_row` / `get_ref_as`.
- `Table::vista_references()` — snapshots the table's relations as `vantage_vista::Reference`s
  (name, target, cardinality, foreign key) for driver factories to fold into `VistaMetadata`.
- `Reference::foreign_key()` on the `Reference` trait — exposes the relation's FK column. **Note:**
  a new required trait method; external `Reference` impls (beyond the built-in `HasOne` / `HasMany`)
  must add it.

## 0.5.3 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.2 — 2026-05-23

The `AnyTable` type-erasing carrier is gone. Type erasure for cross-driver work now lives one layer
up in [`vantage_vista::Vista`](https://docs.rs/vantage-vista/0.4/vantage_vista/struct.Vista.html) —
wrap any typed `Table<T, E>` with `T::vista_factory().from_table(...)` to get a `Vista` carrying
`Record<ciborium::Value>` regardless of the underlying driver.

### Removed

- The `vantage_table::any` module — `AnyTable`, `AnyRecord`, `CborAdapter`, and the inline tests are
  all deleted.
- `Reference::resolve_as_any` — the AnyTable-returning trait method on `Reference`.
- `Table::get_ref` — the legacy method returning `AnyTable`. The typed `Table::get_ref_as` and
  `Table::get_subquery_as` survive; for the row-driven case prefer `Table::get_ref_from_row`.
- `TableLike::get_ref` — the AnyTable-returning default on the `TableLike` trait. The trait itself
  stays (it's used independently by `Box<dyn TableLike>` consumers).
- The commented-out `vantage_table::models_macro` and the `AnyTable`-only `with_pagination` test
  block.
- The `ref_example` example — the AnyTable-flavoured demo it covered is folded into
  `vantage-vista`'s mock-shell + driver factory examples.

### Carried over

- `Table::get_ref_as` and `Table::get_subquery_as` continue to work — their internals route through
  `Reference::build_target` and return typed `Table<T, E2>`, no `AnyTable` involvement.

## 0.5.1 — 2026-05-23

- Restored `tests/table_like.rs`. The previous AnyTable-on-`MockTableSource` tests were disabled
  during the CBOR swap; the file now runs as Vista smoke tests against
  [`MockShell`](https://docs.rs/vantage-vista/0.4/vantage_vista/mocks/struct.MockShell.html) — six
  tests covering table-name/column metadata, value round-trip via `ReadableValueSet` /
  `WritableValueSet` / `InsertableValueSet`, count, and `get_some_value`. These tests survive the
  AnyTable removal scheduled for the next release.
- `MockTableSource` stays JSON-typed for now. The original plan called for converting it to
  `ciborium::Value` so it could bridge into the (about-to-be-removed) `AnyTable`, but with
  `AnyTable` going away that's no longer needed — Vista-flavoured tests use
  [`vantage_vista::mocks::MockShell`](https://docs.rs/vantage-vista/0.4/vantage_vista/mocks/struct.MockShell.html)
  directly.

## 0.5.0 — 2026-05-23

Opens the 0.5 cycle. No code changes in this release beyond a docstring tidy; the version bump marks
the start of the `AnyTable` decommission — the `AnyTable` carrier, the legacy `Table::get_ref` /
`get_ref_as` / `get_subquery_as` methods, and `Reference::resolve_as_any` / `build_target` are
scheduled for removal across the 0.5.x line.

- Dropped a stale cross-link to `vantage_live::LiveTable` from the `AnyTable::from_table_like`
  docstring — the `vantage-live` crate has been removed from the workspace (superseded by
  `vantage-diorama`).

## 0.4.12 — 2026-05-17

- New
  [`Table::clear_orders`](https://docs.rs/vantage-table/0.4.12/vantage_table/struct.Table.html#method.clear_orders)
  drops every order clause — both permanent and temporary. Vista's
  [`add_order`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_order)
  is replace-semantics; this is the primitive its driver shells use to wipe state before pushing the
  new order.

## 0.4.11 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.10 — 2026-05-16

Row-based reference traversal lands at the typed layer; `HasForeign` retires.

- New
  [`Table::get_ref_from_row<E2>(relation, &row)`](https://docs.rs/vantage-table/0.4.10/vantage_table/struct.Table.html#method.get_ref_from_row)
  — reads the join field out of a known parent record and returns `Table<T, E2>` narrowed by one
  eq-condition. No subquery, no deferred fetch.
- New
  [`Table::with_id(id)`](https://docs.rs/vantage-table/0.4.10/vantage_table/struct.Table.html#method.with_id)
  convenience — pairs with `get_some_value` for the "I only know an id" workflow.
- New
  [`Reference::resolve_from_row`](https://docs.rs/vantage-table/0.4.10/vantage_table/references/trait.Reference.html#tymethod.resolve_from_row)
  and
  [`Reference::cardinality`](https://docs.rs/vantage-table/0.4.10/vantage_table/references/trait.Reference.html#tymethod.cardinality)
  trait methods. `HasOne` / `HasMany` implement both; the row-based path lives here and is called by
  the typed `get_ref_from_row` and by every Vista shell. `cardinality()` returns
  [`vantage_vista::ReferenceKind`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/enum.ReferenceKind.html)
  directly — drivers don't need a translation step. Adds `vantage-vista` as a direct dep (was
  already transitive via `vantage-expressions`).
- New
  [`TableSource::eq_value_condition(&self, field, value)`](https://docs.rs/vantage-table/0.4.10/vantage_table/traits/table_source/trait.TableSource.html#method.eq_value_condition)
  — typed-value sibling of `eq_condition`. Default errors; backends that participate in row-based
  traversal override.
- New `Table::ref_kinds() -> Vec<(String, ReferenceKind)>` and
  `Table::ref_cardinality(relation) -> Result<ReferenceKind>` for inspecting registered references
  with cardinality.
- **Breaking**: `HasForeign`, `Table::with_foreign`, `Table::is_foreign_ref`, and
  `Reference::is_foreign` are removed. Cross-persistence refs now live at the Vista layer
  ([`Vista::with_foreign`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/struct.Vista.html#method.with_foreign))
  — `vantage-table` stays single-backend by construction. The one in-tree caller (`vantage-aws`
  Lambda's `log_group`) migrated to a Vista-side registration; out-of-tree callers move their
  closure to `Vista::with_foreign` at the factory site.
- Legacy `Table::get_ref` / `get_ref_as` / `get_subquery_as` and `Reference::resolve_as_any` /
  `build_target` stay for now — slated for deletion in Stage 9 alongside `AnyTable`.

## 0.4.9 — 2026-05-15

- New
  [`TableLike::set_table_name(String)`](https://docs.rs/vantage-table/0.4.9/vantage_table/traits/table_like/trait.TableLike.html#method.set_table_name)
  trait method (default no-op) and matching inherent
  [`Table::set_table_name`](https://docs.rs/vantage-table/0.4.9/vantage_table/struct.Table.html#method.set_table_name).
  `AnyTable` forwards. Lets drivers that use the `table_name` field as a request-shape (REST API
  endpoints, URI templates) swap it at reference-traversal time without rebuilding the table.

## 0.4.8 — 2026-04-30

- `TableLike` gains five reflection / mutation methods so type-erased callers (the new model-driven
  CLI in `vantage-cli-util`, anything else holding an `AnyTable`) can reach metadata that previously
  only existed on the typed side. All have default impls so existing implementors compile unchanged.
  - `id_field_name() -> Option<String>`
  - `title_field_names() -> Vec<String>`
  - `column_types() -> IndexMap<String, &'static str>`
  - `get_ref_names() -> Vec<String>`
  - `add_condition_eq(field, value) -> Result<()>`
- New `TableSource::eq_condition(field, value) -> Result<Self::Condition>` (default: error).
  Backends that support textual eq filtering override; `add_condition_eq` dispatches through it.
- New `Table::with_title_column_of::<Type>(name)` builder — adds a typed column and records its name
  in an ordered `title_fields: Vec<String>` on the table. `title_field_names()` returns that vec,
  then unions in any columns that carry `ColumnFlag::TitleField` directly.
- `AnyTable` and the internal `CborAdapter` forward all five new methods through to the wrapped
  table.

## 0.4.7 — 2026-04-29

- New `AnyTable::get_ref(relation) -> Result<AnyTable>`. Lets reference traversal continue on the
  type-erased side — previously `get_ref` only existed on the typed `Table<T, E>`, so once you
  wrapped a table into `AnyTable` the relation graph was unreachable.
- `TableLike` gains a `get_ref` method with a default impl that errors out
  (`"get_ref not supported on this TableLike"`). `Table<T, E>` overrides to delegate to the
  inherent; `AnyTable` and the internal `CborAdapter` forward to the wrapped table; downstream
  wrappers like `vantage_live::LiveTable` override to forward through to their master.
- The trait method is sync — `Reference::resolve_as_any` is sync (no IO), so callers don't need an
  `.await`.

## 0.4.6 — 2026-04-26

- New `AnyTable::from_table_like<T: TableLike<…>>` constructor. Wraps any table-like type that
  already speaks `Value = CborValue, Id = String` — needed by `vantage-live::LiveTable`, which is
  `TableLike` but not a `Table<T, E>` instance.

## 0.4.5 — 2026-04-26

- New `ColumnFlag::Indexed` variant. UI hint that a column is cheap to sort or filter on;
  `vantage-redb` is the only backend that uses it for actual index maintenance.

## 0.4.4 — 2026-04-25

- **Breaking**: `AnyTable` now carries `ciborium::Value` instead of `serde_json::Value`. Backends
  already store CBOR (surreal/sql) or BSON (mongo) internally; this drops the last lossy JSON hop at
  the type-erased boundary.
- Renames the internal `JsonAdapter` to `CborAdapter`. Constructor signatures (`AnyTable::new` /
  `AnyTable::from_table`) unchanged at call sites.
- New `CborValueExt` trait re-exported from `prelude` — adds `as_str()`, `as_i64()`, `as_u64()`,
  `as_f64()`, `get(&str)`, `get_mut(&str)` so consumer code stays one-liner-shaped on top of
  `Record<ciborium::Value>`.
- Migration: AnyTable consumers that matched on JSON variants need to either match on
  `ciborium::Value` arms or call `serde_json::to_value(&record)?` at the consumer edge.
