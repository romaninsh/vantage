# Changelog

## 3.10.0 — 2026-12-26

- **Breaking:** a vista gives a duration as CBOR tag 1002, the form all drivers share, also inside lists, maps and ranges. It was SurrealDB's tag 14 with `[seconds, nanoseconds]`. Read it with `vantage_types::temporal::as_duration`, which takes both.
- **Breaking:** a column declared `duration` has the type `chrono::TimeDelta`; it was `std::time::Duration`. Tables and entity structs in Rust can use either.
- A `duration` column takes `2h45m`, `PT2H45M` or `02:45:00`. A bare number, and a negative length, which SurrealDB can't hold, are refused with the column's name. So is a filter value that isn't a duration; it used to match by SurrealDB's order of types. `>`, `>=`, `<` and `<=` against no value (null or `""`) select nothing.
- `sum`, `avg`, `min` and `max` of a duration column are durations. A total too long to hold is an error naming the column.
- In scripts, `surreal::time_now() - days(2)` works, and `surreal::expr` and the operators take a `Duration`. A rule's `where` on a duration column takes `"2h"`, and refuses empty text: match unset with `null()`.
- `TimeDelta` and `std::time::Duration` convert to and from SurrealDB values, and can be used in expressions.
- **Breaking:** a duration in JSON has no trailing zeros, `PT0.5S`; it had nine digits. As text for people it is `2h45m`.
- Fix: a SurrealDB set can be written back as it was read.

## 3.9.0 — 2026-12-26

- Null written to a text column (`type: string`, or no `type:`) is stored as `NONE`, as on every other column type, so a cleared text field can be saved into `option<string>`. SurrealDB used to refuse it: ``Expected `none | string` but found `NULL` ``. `""` is still stored as an empty text. A field typed `string | null`, which takes no `NONE`, still gets `NULL` once `check_schema` has run; without the check the write is refused, so call it after connecting or define the field as `option<string>`. A `string | null` field inside an object written as a contained record isn't recognised and gets `NONE`: define it as `option<string>`.
- On a table without a schema, a text field written as null is now removed from the row instead of being stored as `NULL`; so is a stored `NULL` when its row is read and saved back. The `is` and `is_not` null conditions match both, but an `=` condition on null, and handwritten SurrealQL that tests `= NULL` or `IS NULL`, don't match a removed field (`= NONE` does).
- Fix: an insert or a replace with null in a column the set fixes (`price = 7`) fills it with the set's value on typed columns too. It was refused with `value conflicts with the set it is written into`; only text columns were filled. `AnySurrealType::is_null` is now true for `NONE`, so `with_timestamps` and `with_generated_id` also fill a column given as `NONE`, and a patch that writes null to a column in a set narrowed by `= NONE` is refused, as it already was for `= NULL`.

## 3.8.1 — 2026-12-24

- A vista reads a duration as SurrealDB's compact `Tag(14, [seconds, nanos])` again, as it did up to 3.7.0, so a grid shows a list such as `[9900]` again. The text form of 3.8.0, `Tag(13, "2h45m")`, is withdrawn: one duration form for every driver is being designed, and callers would have had to change twice. A write still takes either form, and clearing a `duration` or `decimal` field still saves no value.

## 3.8.0 — 2026-12-24

- A vista reads a duration as its text, `Tag(13, "2h45m")`, in SurrealDB's own notation (`1w2d`, `1s500ms`, `0ns` for none). It used to pass SurrealDB's compact form through, `Tag(14, [seconds, nanos])` with zeros left out, which read above the driver as a list: `[9900]` in a grid, `[]` for none, and a Rhai script that copied one `duration` column to another was refused with "`[]` doesn't fit type `duration`". The text writes back to a `duration` column as it is. Durations nested in objects and arrays read the same way. Code that decodes `Tag(14, …)` from a vista read has to take the text instead.
- Clearing a `duration` or `decimal` field in a form saves no value. The form sends an empty text inside the type's tag, which used to be refused. As a condition's value it compares like `""`.

## 3.7.0 — 2026-12-22

- `Vista::lock()` is accepted inside a transaction, so a script with `lock()` runs on SurrealDB. Reads don't change: SurrealDB already fails the second of two transactions that write one record. A record that is read with `lock()` but not written isn't protected. Outside a transaction it fails with `lock() needs a transaction`.

## 3.6.0 — 2026-12-17

- A relation expression read from a sub-select (a has_one's field over `keys:`, an ordered or limited aggregate, a list) narrows by every key of its relation (vantage-table 6.1.0). Before, a relation with several keys was refused.
- A roll-up, or a count or `exists` without a limit, over a relation with more than one key is refused when a query includes the column, with ``roll-up over `lines`: SurrealDB can't join a roll-up by more than one key``. It used to be refused when the roll-up was added.
- A dotted column follows the record link a key holds, so one through a relation with several keys, or with a key on another target column, is refused when the table is built, naming the relation.
- Requires vantage-table 6.1.0.

## 3.5.0 — 2026-12-16

- Rhai: `table.sum(c)`, `table.avg(c)`, `table.min(c)`, `table.max(c)` and `table.count()` in an `expr:` script give a total of the rows the list matches: the table's conditions, access rules, filters and search, without its order and page. `c` may be an expression column; rows without a value, or with NULL, are skipped; an unknown column fails the load, and a column totalling itself fails through the cycle check. A record read by its id carries the table's total.
- A list computes each total once per page: the totals move into a `LET` ahead of the `SELECT`, and equal totals share one. A query without a total is sent as before. A filter or sort on a total is still computed per row, which is slow on a large table.
- A child's total read through a relation (`table.ref("lines").sum("share")`, where `share` divides by `table.sum("net")`) is over that parent's children, over either link (`<~child` or a `$parent` sub-select). A relation's `where` on such a column is per parent too.

## 3.4.0 — 2026-12-12

- `type: binary` columns: the declared type maps to SurrealDB `bytes`, and table vistas advertise `Capability::Binary` (read-only `rhai:` and `base:` vistas don't). Only CBOR bytes are written; `""` and null store `NONE`, and text is refused with "`content`: expected bytes". A list and a window leave the column out (the SELECT doesn't name it), and a change event comes without it (the live query still sends the bytes; the vista drops them); a get of one row reads it. A 20 MB file round-trips (surreal-client 1.2.4).

## 3.3.1 — 2026-11-27

- A table with an integer record key (`CREATE todo:7`) reads again instead of failing with `row missing id field`: the key reads as id `"7"`, and an id written as an integer (`"7"`, `"-1"`) addresses the integer key for get, patch, delete and insert. `"007"` and `"+7"` stay text keys (`todo:⟨007⟩`), so a zero-padded row is written back to itself, not to `todo:7`. A record whose key is an array or an object fails the list with ``list_table_values: `todo:[1, 2]` has an array key, which Vantage tables can't address``. Text keys made only of digits (`todo:⟨7⟩`), including ones vantage-surrealdb 3.3.0 and earlier wrote when given an id like `"7"`, can no longer be reached by id.
- A vista condition with a datetime against a `date` column: the operand becomes its UTC date (sent as its midnight, as dates are stored), so `where("due", "lte", now + 7 days)` lists and counts the rows due by that day, `lt now` excludes today, `gte now` includes today and `eq now` matches today's rows. Before, the list and the count failed with `SurrealDB can't decode a parameter carrying this CBOR tag (tag: 0`. A datetime operand on a column without a datetime type is sent as SurrealDB's datetime too, as a write sends it. Datetime text (`"2026-12-04T15:00:00Z"`) on a `date` column isn't truncated; it's compared as text, as before, and a write of a datetime carrying a time of day to a `date` column is still refused.

## 3.3.0 — 2026-11-27

- A `nested_path` column saved as null removes its field from the host object (vantage-table 6.0.0); before, the object kept `de_DE: NULL`. Writes stay read-merge-write.
- A `nested_path` host written whole keeps fields no nested column reads (`name = {en_US, fr_FR}`), and Validate hooks see a nested column's new value (vantage-table 6.0.0).
- Rhai: `surreal::json(expr, key)` renders `expr["key"]`, the key letters, digits, `_`, `-` and `@` (`sr@latin`); anything else is refused, since the key is written into the query. `table.column(name)` in an `expr:` script gives an expression column's expression (a `nested_path` column's field read, another `expr:`), else the stored field; an unknown name is refused with ``table.column("<name>"): no such column``. So `surreal::coalesce(surreal::json(table.column("name"), "de_DE"), table.column("name_en"))` reads `name["de_DE"] ?? name.en_US`.
- `build_from_spec_in(spec, cx)`: `lazy:` columns compile on the context's script host, on the root table, its reference targets and its `base:` table. Requires vantage-table 6.0.0.
- Vista and rule conditions `"is"` / `"is_not"`: `null()` matches a missing field and a stored NULL (`(t = NONE OR t = NULL)`, negated `(t != NONE AND t != NULL)`); `"is_not"` with a value also counts rows without the field (`(t != $v OR t = NONE)`).
- `nested_path: name.en_US` on a spec column (vantage-vista 3.2.0): the column reads field `en_US` of the object in `name`, and a patch or insert through it writes only that field, keeping the others. The host's `contains_one` is unlisted; a host the spec doesn't declare is added as a hidden `json` column. A path is one field below its host. A nested column whose `surreal.field` differs from its path, a host stored under another field, and a `nested_path` column on a `base:` vista are refused when the table loads.

## 3.2.0 — 2026-11-23

- Rhai: `surreal::concat([parts])` (`string::concat`) and `surreal::concat_ws(sep, [parts])` (`array::join` over the parts that are not NONE or NULL), with `sql::concat`'s argument rules: a string is a bound value, a number or bool is bound as its text (`1.5` → `"1.5"`, not SurrealDB's `1.5f`; `true` → `"true"`).
- `surreal::concat` reads NONE when a part is NONE or NULL, as a NULL part makes `sql::concat` NULL, instead of joining the text `NONE` / `NULL` into the value.

## 3.1.0 — 2026-11-23

- Relation expressions (`Table::with_relation_column`): roll-up ops and `exists` read the child rows as roll-ups do (`<~child[WHERE …]` or a `$parent` subquery); `first`, `join_concat`, `join_json` and limited aggregates read an ordered sub-select `(SELECT … AS v, … AS o0 … ORDER BY o0).v`; `field` follows the record link, or reads the sub-select when the target has conditions or a query source, joins on a column other than its id, or the chain narrows it, so the target's conditions hold as on SQL; a paginated target is refused. Limited aggregates skip missing values after the limit, as SQL does; `count` and `exists` count rows whether or not they project `id`; a limit outside `0..=4294967295` is refused, naming the relation. A roll-up of a child's expression column aggregates the expression through the sub-select instead of being refused.
- A `WHERE` (and a `<~child[WHERE …]` filter) wraps a condition holding `OR` (as a word, any spacing), `||`, `??` or `?:` when other conditions join it, so `a OR b` can't escape a relation's correlation or a table's own conditions.
- Rhai: `vista::rhai_source::eval_column_expr(code, table, env)` with the same `table.ref(…)` relation vocabulary as the SQL dialects. `.limit(n)` refuses a negative `n`.
- An `expr:` that reads `table` (a relation expression, `let t = table;` included) runs when a query includes the column; a plain one still runs once at build.

## 3.0.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<AnySurrealType>` and the vista shell's
  `insert` returns `(String, Inserted<CborValue>)`. Use `.into_record()` for the row.
- An insert reports `Created`, or `Existed` with the stored record when the id is already in the
  set.
- Queries, live queries and transaction begin/rollback fail `Unavailable` when the server wasn't
  reached: a dropped or refused connection, a timeout, a WebSocket or IO failure, a reconnect
  still backing off, an HTTP 5xx. A statement the server answered with an error is not.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 2.7.0 — 2026-11-21

- A patch wrote with `UPDATE … MERGE`, which folds an object into the stored one at every
  level, so a whole contained host value (`address: {city: "Paris"}`) kept the stored fields it
  left out. A patch now sets each field it names (`UPDATE … SET`): an object value replaces the
  stored object, as on the other drivers. Fields the patch doesn't name stay as they were.

## 2.6.0 — 2026-11-21

- YAML column type `json`: an object or an array as one value, unchecked inside. It takes JSON text
  too and refuses a scalar naming the column. The schema check accepts a `json` column over an
  `object` or `array` field.
- Contained relations: `contained_records` / `contained_host` map a host column's object or array
  of objects to records and back, so writes to it go through the contained table (vantage-table
  4.2.0); a host given as JSON text is parsed first.
- Requires vantage-table 4.2.0.

## 2.5.0 — 2026-11-20

- Fix: writing a `time` value hung until the request deadline. The carrier's `Tag(101)` reached
  the server, which can't decode it and so answered without a request id. `time` is now stored
  as text in the carrier form, and a query parameter carrying a tag SurrealDB doesn't decode is
  refused at once as `InvalidValue`, naming the tag.
- Vista reads give the carrier forms of `vantage_types::temporal` by declared column type: a
  `timestamp` (and any other datetime, nested ones too) reads as `Tag(0,
  "…T16:01:00.000000Z")` instead of `Tag(12)`, a `date` as `Tag(1004)`, a `time` as `Tag(101)`;
  NONE in those columns reads as null. A stored value that isn't its column's kind fails the
  read, naming the column; a `date` column refuses a datetime with a time of day on write.
- Conditions on those columns compare in the same forms.
- Tests: SurrealDB runs `contract::check_temporal`.

## 2.4.4 — 2026-11-19

- Tests: run `contract::check_list_condition`.

## 2.4.3 — 2026-11-18

- The by-id writes (insert, replace, upsert, patch, delete) refuse a record id whose table part
  names another table, with "record id belongs to another table". Before, `user:admin` written
  through a `client` table ran `UPSERT user:admin` or `DELETE user:admin` against the `user`
  record. A Rhai `patch` of such an id now raises this error where it used to return `false`.
  On a table with an update hook the stored row is read first, so a foreign id there still
  fails as a row outside the set.

## 2.4.2 — 2026-11-17

- A roll-up reads through a bare record-reference lookup, `<~line[WHERE …]` (or
  `doc<~line` for a `keys:` join), when its link is the child's only `REFERENCE` field. A child
  with several `REFERENCE` fields reads through the `$parent` subquery, which a bare lookup
  would mix up; no slow-link warning for it. The `<~(line FIELD invoice)` form is gone.
- The Rhai query vocabulary has `or_` and `and_` on expressions:
  `(surreal::ident("a") == 1).or_(surreal::ident("b") == 2)` renders `(a = 1 OR b = 2)`.
- Fix: in an engine with the `surreal::` vocabulary, the comparison operators build SurrealQL
  only when an operand is a builder expression or identifier. Plain values compare to a bool as
  Rhai compares them, so `["a", "b"].contains("a")` is `true` again and `() == "x"` is `false`.
- A write SurrealDB refuses to coerce for a field `schema_mismatches` lists fails as an invalid
  value naming the column, its declared type, the field's type and the hint; the database's
  error stays underneath.
- Schema-mismatch hints for a field still typed `string` under a `references:`, `timestamp` or
  `date` column give the SurrealQL that retypes the field and converts the stored text
  (`type::record`, `type::datetime`).
- A live frame without a record id is logged at warn before it is skipped.
- A dotted column to an `expr:` column of the target (`bakery.label`) fails the build naming it:
  SurrealDB follows a link to a stored field only. Declare an `expr:` on the table itself
  instead. Before, it read a field that doesn't exist (`NONE`).

## 2.4.1 — 2026-11-16

- Drops the unused `md5` and `serde_path_to_error` dependencies. The `decimal` feature no longer
  enables surreal-client's `decimal`, which compiled nothing.
- Requires vantage-table 4.0.0. Roll-up columns are built when a query is built, and only for
  the columns it selects; the slow-link warning comes with the first query. A roll-up over the
  table's own relation that aggregates another column counts correctly; a column rolling up
  itself is an error.
- A table narrowed by a related table (`fk IN (parent ids)`, as an inherited access rule does)
  reads the parent in the same statement, so inside a transaction it sees the transaction's
  rows. Before, the parent was read first, on the connection that built the condition.

## 2.4.0 — 2026-11-14

- A SurrealDB Vista takes `add_order` (`ORDER BY a, b`): later columns break the ties of the
  first, so a Rhai `.sort("a").sort("b")` sorts by both. Requires vantage-vista 2.11.0.

## 2.3.1 — 2026-11-13

Requires vantage-table 3.8.0.

- Fix (VAN-421): `surreal::fx` accepts number, string, array and map arguments, not only
  expressions and identifiers.
- Fix (VAN-389): a YAML spec id column flagged `auto` marks the Vista id `Auto`, so a scripted
  insert can leave the id out. SurrealDB makes only the record id, so `auto` on any other id
  column is a build error naming the column; the insert would write a row it can't read back.

## 2.3.0 — 2026-11-11

- Typed writes. The driver implements `TableSource::coerce_column_value`, so a written value is
  typed by its column before it reaches the database: `"2026-12-10"` on a `date` or `timestamp`
  column becomes a SurrealDB datetime, `"client:bob"` or a bare key on a column that is a
  has-one key or declares `references:` becomes a record link, number text becomes a number. A
  value that does not fit is `ErrorKind::InvalidValue` and nothing is written. Hook output is
  idempotent, so a row read and written back unchanged stays unchanged; a stored datetime on a
  `date` column passes as it is even when it is not at midnight UTC, while date text with a time
  of day is refused. A Rust-typed column declared `Option<T>` is typed as `T`.
- No value on a typed column (null, `""`, or a patch that clears it) is written as `NONE`.
  `string` columns keep `NULL`.
- The factory accepts the full YAML type vocabulary from one list: int, float, bool, string,
  thing/record, timestamp/datetime, date, time, duration, decimal and `bytes`. `bytes` is an
  integer byte count, as in the UI schema; `binary` data is `Vec<u8>` in typed tables. New type
  impls for `NaiveDate`, `NaiveTime` and `std::time::Duration` (text such as `1h30m` is parsed).
- Conditions type their operands with the same hook (`narrow.rs`), so `due = "2026-12-10"` and
  `client = "abc"` match what a write would store, including inside `in` lists and on `expr:`
  columns over record links. A value that does not fit is compared as given and matches nothing.
  The shell's `comparable_condition` returns the typed form for live admission.
- `SurrealDB::check_schema()` reads `INFO FOR DB` and `INFO FOR TABLE` for references and field
  types. `SurrealDB::schema_mismatches(&Table)` returns `SchemaMismatch` entries (a `string`
  column over a `datetime` field, a typed column whose field takes `null` but not `none`) with a
  hint, and building a stored table logs each once. `check_references` is deprecated for
  `check_schema`.
- Fix: a roll-up over a `keys:` relation joined on a parent column other than the id reads that
  column: `doc<~(line FIELD doc)` over a `REFERENCE` link (a parent without the column has no
  rows), else `WHERE doc = $parent.doc`. Its slow-form warning names the link field and the
  table the parent's key column references.
- Requires surreal-client 1.2.0, vantage-table 3.7.0, vantage-types 1.1.0, vantage-vista 2.10.0
  and vantage-core 1.3.0.

## 2.2.4 — 2026-11-07

- Requires vantage-vista 2.9.0, vantage-table 3.5.0 and vantage-expressions 1.3.0.
- `SurrealSelect::as_avg` renders `math::mean(column)`. `try_related_correlated_condition`
  wraps `related_correlated_condition`, so `get_subquery_*` keeps working under vantage-table
  3.5.0.
- Roll-up columns (`Table::with_rollup`). Over a link declared `REFERENCE` they read the
  record-reference lookup off the parent row, `math::sum(<~(line FIELD invoice)[WHERE …].net)`.
  Over any other link they fall back to a correlated
  `(SELECT VALUE net FROM line WHERE invoice = $parent.id)` and log a warning, once per link,
  naming the `DEFINE FIELD invoice ON line TYPE record<invoice> REFERENCE;` that makes it fast.
  Both forms give the same numbers: count and sum read 0 over no rows, min, max and avg NONE, and
  rows without the value are skipped. Min and max use `array::min` / `array::max`, so dates work.
  A query-sourced child always takes the subquery, which keeps its query; `<~` would read the
  whole stored table. A computed child column is refused: both forms read the stored field.
- `SurrealDB::check_references` reads the schema (`INFO FOR DB`, `INFO FOR TABLE`) and remembers
  the `REFERENCE` links. Call it after connecting and after a schema change; until it runs,
  roll-ups use the `$parent` form.
- A `base:` vista builds the references it declares itself, such as
  `nominal: { type: string, references: nominal }` on a grouped trial balance. Before, the build
  failed with "spec reference is absent from the built table's references". A has_one keyed by a
  field the derived table has no column for is still refused. Its dotted columns
  (`nominal.code`) are imported after those references, so they traverse instead of reading a
  missing ⟨nominal.code⟩ field.
- The vista's upsert goes through `Table::upsert_value`: an insert of a missing row, a replace of
  a stored one, each with its own hooks.
- Vista insert, replace, upsert and patch write a `Tag(0, rfc3339)` datetime as
  `Tag(12, [seconds, nanos])`, nested in objects and arrays too. SurrealDB refuses tag 0, so
  Rhai's `now()` and the audit logger's `at` failed to save.
- The preview renders a window as `LIMIT n START m` (`preview_window`), so `preview_script`
  shows a script's `limit`/`offset`. With no window asked for it is the plain preview, so a
  table's own pagination stays in it, as it stays in the read.
- Tests: a golden pins the book's record-reference roll-up (`<~(order FIELD client)`), which replaces a
  `$parent.id` subquery that scanned the whole child table per row. It names the link field,
  so orders referencing the client through another field stay out.

## 2.2.3 — 2026-11-04

- Requires vantage-table 3.4.1.
- A dotted column (`customer.name`) sorts. It orders by its escaped alias, `ORDER BY
  ⟨customer.name⟩`; before, it wasn't `orderable` and a sort on it was refused.
- Test data: `scripts/db/v2.surql` loads on SurrealDB 4.0, which refuses `FLEXIBLE` on a field of
  a `SCHEMALESS` table (it was a no-op there).

## 2.2.2 — 2026-11-01

- Tests only: a patch that sets an `expr:` column is refused and leaves the stored field alone
  (VAN-460, fixed in vantage-table 3.2.1).

## 2.2.1 — 2026-11-01

- A reference or contained target over a query (`rhai:` or `base:`) is read-only. `from_table`
  built it with write capabilities, so a patch through the reference reached the underlying table
  (VAN-461).

## 2.2.0 — 2026-10-31

Requires vantage-vista 2.6.0, vantage-table 3.2.0 and surreal-client 1.1.0.

- SurrealDB 3+ takes part in a `Transaction`, through the shared `TxSlot`. Each transaction runs on
  its own connection, so it doesn't hold up other queries.

## 2.1.2 — 2026-10-26

- Tests of one behaviour are folded into one test each (vista reference traversal, update hooks on
  patch and replace) and tests another test already covers are dropped: 231 tests become 225 with
  the same coverage. No API or behaviour change.

## 2.1.1 — 2026-10-19

- Requires vantage-table 3.0.0 and vantage-vista 2.1.0.
- A write the connection may not perform now fails. SurrealDB answers a refused write (a `VIEWER`
  user, or table permissions) with an empty result, which the driver took for success: a delete
  of a row it could not remove returned `Ok`, so after-delete hooks ran for a row still there.
  - `delete` runs `DELETE … RETURN BEFORE`; when it removes nothing and the set still holds the
    row, it errors with "delete of `item:x` had no effect: the connection may not delete it".
    Deleting a missing row stays a successful no-op.
  - `delete_all` errors when rows of the set remain afterwards.
  - `insert` (with or without an id), `replace` and `patch` say the write had no effect instead
    of "expected map in array result" or "Row not found". A patch of a missing row is still
    `NotFound`.
- `vista::register_rule_conditions(engine)` (`rhai` feature): the `surreal::` vocabulary and
  `table.with_condition(<expr>)` for rule scripts, narrowing the table as a `modify:` script's
  `with_condition` narrows a vista. SQLite, Postgres and CSV have no `modify:` vocabulary and no
  rule `with_condition`; there it is "function not found".
- `SurrealVistaFactory::with_injector(TableInjector<SurrealDB>)`. The injector runs on the root
  table, each reference target (plain or `rhai:`), each `base:` table, and `table()` inside
  `modify:` scripts.
- `in_values_condition` builds `col IN [..]`; `describe_condition` and `condition_column` are
  implemented.
- The shell's `watch` runs the table's `BeforeSelect` hooks first.
- Writable vistas advertise `writes_reach_hooks`.

## 2.0.1 — 2026-10-15

- The in-crate unit tests move to the blackbox suite under `tests/`, duplicate tests are dropped,
  and public behaviour the docs promise but nothing tested gets a test. No API or behaviour change.
- The book's two examples tested by in-crate tests now point at blackbox tests in
  `tests/6_vista/query_sourced.rs`.
- Doc fixes: `SurrealRefBlock::rhai` says a build without the `rhai` feature fails, and `Sum` and
  `SurrealReturn` describe themselves instead of carrying `Identifier`'s doc.

## 2.0.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0: `fetch_page`, `set_page_size` and the page-number
  `fetch_next` are gone, `fetch_window` returns a `Page`, and `Cursor` is not advertised.
- `SurrealSpecResolver` is removed; `with_resolver` takes
  `Arc<dyn SpecResolver<SurrealVistaSpec>>`. A closure passed there needs an annotated parameter
  (`|name: &str| ..`).
- `rhai_engine::surreal_env` is removed; `register_surreal_onto` registers the current-record
  anchor itself.
- Rhai free functions are namespaced: `surreal::select()`, `surreal::ident("x")`,
  `surreal::graph(..)`, `surreal::me`, and so on, in `surreal: { rhai, modify }`, reference
  scripts, column `expr:` and `register_surreal_engine!` hosts. A bare call is "Function not
  found"; methods, indexers, operators and `with_condition` are unchanged.
- The `table("x")` alias for `ident` is removed; write `surreal::ident("x")`.
- `surreal::graph` errors name `surreal::me` where they said `me`.
- A `surreal: { modify }` script or a reference `rhai:` script without the `rhai` feature fails
  the build; a `modify:` script was ignored.
- Join traversal is strict: the target must declare the join column (a has-many's foreign key).
- A record id held as text is re-tagged on the id column and on record-link columns for every
  caller. A link column declared `string` with no has-one reference on its table no longer
  matches a record held as text.
- `NotInSet` is refused as `unsupported(FilterOps)`, so `Vista::with_query` evaluates it locally.
- `preview()` is `{query}`; the old JSON's `table` and `page_size` keys are gone. The driver name
  is `vista.driver_name()`.
- `get_ref` on an undeclared relation is "unknown relation (relation: x)", still `is_not_found()`.
- `get_ref(rel, None)` on a contained relation returns the bare target without write
  capabilities; it was `IncorrectUsage`.
- A script's `table(name)` that the spec resolver doesn't know is `is_not_found()`.
- `from_table` names each target by its built table and fails when a target can't be built; it
  dropped such a relation. `build_from_spec` fails on an inherited relation it can't build.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is.
- A spec reference with `keys:` narrows on every declared key; only `foreign_key` was used before.

### Other changes

- References lowered through `ReferenceSpec::to_reference`; column-level `references:` reach the
  vista metadata, and a `base:` vista declaring a reference its built table lacks is an error.
- A condition on `root.leaf` under a declared stored root is evaluated natively: SurrealQL walks
  into a nested object or follows a record link (`bakery.name`).
- `insert(None)` reads the stored row back through the set; `upsert` is one `UPSERT … CONTENT`.
- Native conditions take `Expression<AnySurrealType>`, keyed by the rendered SurrealQL.
- `watch` is refused by Vista without `Subscribe`.
- A failed removal of the previous quicksearch condition propagates from `set_search`.
- `SurrealVistaFactory` is `Clone`.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 1.0.1 — 2026-10-10

- Fixed: filtering a Vista by an `expr:` column matches on the expression, not its alias (VAN-254).

## 1.0.0 — 2026-10-10

- Vista shells advertise `fetch_window`.
- **Breaking:** `SurrealTableExt::select_column` renamed `select_values`.
- Compact datetime and duration CBOR payloads without nanos decode.
- Removed the uncompiled modules `associated_query`, `column`, `conditional`, `field_projection`,
  `prelude`, `protocol`, `typed_expression` and `surrealdb::selectsource`.
- Retired the pre-0.3 test files.
- Depends on `surreal-client` 1.0.0.

## 0.7.1 — 2026-10-07

- Removed the uncompiled `table/` module.

## 0.7.0 — 2026-10-05

- **Breaking:** delete of a missing record or one outside the table's conditions is `Ok`.
- Fixed: the Rhai `thing(table, id)` constructor wrote both strings into the query text and called
  `type::thing`, which SurrealDB 3 no longer has; it now renders `type::record` with both parts as
  bound parameters.
- Insert, replace, patch and delete are confined to the table's conditions; an id held outside the
  set is `Conflict`; a written record must satisfy the conditions (`SELECT … FROM [record] WHERE`).
- `condition_equality`: `field = value` conditions fill on insert.
- Vista shells advertise `can_confine_writes`.

## 0.6.24 — 2026-10-04

- Error messages carry context fields instead of formatted text.

- The vista factory uses the shared spec helpers.
- Deferred parameters resolve through `Expression::resolve_deferred`.
- Depends on `vantage-expressions` 1.0.1, `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.23 — 2026-10-03

- Spec `lazy:` columns become Vista computed columns, traversal targets included.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.22 — 2026-10-03

- `count()` on a grouped query table counts the grouped rows instead of returning 0.
- Deleting an existing row no longer reports it as not found (`DELETE … RETURN BEFORE`).

## 0.6.21 — 2026-10-03

- Rhai scripts use vantage-vista's `DataVocab`: `table("t").where(..)` replaces
  `add_condition_eq` and the other conventional verbs in `modify:` and reference scripts.
- `with_condition(expr)` works on `self` only; on `table(name)` it is an error naming the verb.
- Update and delete of a missing record fail with `ErrorKind::NotFound`.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0, `vantage-rhai` 1.0.0,
  `surreal-client` 0.6.5.

## 0.6.20 — 2026-09-13

- Observation args reach a query-sourced vista's `rhai:` script as the
  `args` map (`args.bakery`, …), mirroring vantage-sql's driver-block
  `args`: set programmatically on `SurrealTableBlock.args` (never from
  YAML), forwarded to `rhai:` sources and `base:` transforms; a
  `modify:` script runs without them. Values are plain strings ("" =
  unset by convention) and bind as parameters like every other scalar.
  `args.get("name") ?? ""` is the one-line read.

## 0.6.19 — 2026-09-08

- `add_op_condition` handles `FilterOp::Like` as SurrealDB's fuzzy operator
  (`field ~ 'smith'`), spelled directly since the typed column expressions
  have no combinator for it.

## 0.6.18 — 2026-09-05

- The `rhai` feature runs on `vantage-rhai` hosts: `SurrealVocab` is the
  vendor vocabulary, `register_surreal_engine!` emits a lazily built,
  bounded host (`__host()`), and the query-source, traversal and `modify`
  sites all evaluate through it. Registration order is kept — vendor first,
  then vista's conventional verbs — so `table("x")` still yields a Vista.
- `me` is bound through `surreal_env(env)` / `TableShell::rhai_env` instead
  of an `engine.on_var` hook. The hook collided with the host's own resolver
  (rhai keeps the last `on_var`), so one of them silently stopped working;
  a test now checks that `me.field` resolves while a resolver records reads
  on the same host.
- `set_max_expr_depths` is gone from the registration path; limits are the
  host's.

## 0.6.17 — 2026-08-22

- **Bug fix (data loss):** `delete_all` on a conditioned table deleted the whole
  table. `delete_table_all_values` rendered a bare `DELETE <table>` and never
  read the table's conditions, so a caller that narrowed a table and then
  deleted it lost every row. The conditions are now applied.

## 0.6.16 — 2026-08-16

- `SurrealTableShell` implements `preview_query`, returning the SurrealQL SELECT
  with conditions, ordering and page size applied.
- `SurrealTableShell::preview_query` reports the shell's `page_size`. It is
  consumed by `fetch_page`/`fetch_next` rather than by the statement, so it is
  named separately instead of folded into a `LIMIT` a plain list never sends.

## 0.6.15 — 2026-08-12

- **Bug fix:** `SurrealTableShell::get_ref_target` resolves relations whose
  target constructor returns a typed table. It went through an entity-typed
  downcast that failed, so a reference field's list of eligible rows came back
  as an error.
- **Bug fix:** `Thing::expr` escapes the table and the id through the
  surreal-client authority. A record id with a dash (`tag:75KE-F3HG`) parsed
  as a subtraction and matched no record; it now renders as `tag:⟨75KE-F3HG⟩`.
- **Bug fix:** `insert` honours the idempotent `WritableDataSet` contract. A
  duplicate `CREATE` returns the existing record instead of failing (SurrealDB
  v3 rejects a duplicate `INSERT` too).
- `SurrealType` is implemented for chrono `DateTime<Utc>`, reusing the tag-12
  helpers from vantage-types.

## 0.6.13 — 2026-08-07

- **Bug fix:** a search keeps the conditions of the table. The search
  looks in each column, and `AND` binds more tightly than `OR`. Thus
  `status = 'registered' AND <first branch> OR <second branch>` let each
  row that matched a later branch ignore the status condition. The
  branches are now one group with brackets.
- **Bug fix:** a search also looks in computed columns. The query writes
  a column with an `expr:` script as `(<expr>) AS <name>`. The alias does
  not exist where the `WHERE` clause runs, and thus a search on the alias
  matched no rows. The search now uses the expression.
- `or_` and `and_` on `SurrealOperation` make alternatives. Do not write
  `"a OR b"` as text. These methods give a `ConditionGroup`, which writes
  one set of brackets around the chain and no brackets around each
  operand: `a.or_(b).or_(c)` gives `(a OR b OR c)`. A chain stays flat.
  To make a different group, nest the calls: `a.or_(b.or_(c))`.

## 0.6.12 — 2026-07-28

- `fetch_window` serves a row-indexed window as `LIMIT n START m`. The
  capability is implemented but **not yet advertised**: `can_fetch_window`
  switches every SurrealDB table to lazy paging, and a paged grid cannot yet
  bootstrap from a cold cache — with no rows it renders its loading view rather
  than a row list, so nothing reports a visible range and no window is ever
  asked for. It goes on once the first window is driven by the open rather than
  by the viewport.

## 0.6.11 — 2026-07-23

- `add_op_condition` pushes non-equality filters into the SurrealDB query: `!=`,
  `<`, `<=`, `>`, `>=`, and `in` (`column.in_` over a `Value::Array` operand).
  The factory advertises `can_filter_operators`. `not_in_set` has no builder form
  yet and reports `Unimplemented`, so the caller filters it locally.

## 0.6.10 — 2026-07-23

- `SurrealTableShell` implements `get_ref_target` — the bare, unconditioned
  target of a relation — mirroring `get_ref`'s factory wrap (resolver threaded).
  Without it the edit-form reference dropdown, which lists a relation's eligible
  rows via `Dio::get_ref_target`, failed with `Unimplemented`; row-conditioned
  drill-down (`get_ref`) already worked.
- Doc-comment fix: give the `register_surreal_engine!` intra-doc link an
  explicit `crate::` path so `cargo doc --all-features` passes `-D warnings`.

## 0.6.9 — 2026-07-23

- Doc-comment fix: escape a generic in module docs so `rustdoc -D
  warnings` passes. No code change.

## 0.6.8 — 2026-07-22

- Reference narrowing coerces string-form record ids: `coerce_reference_value`
  re-tags a `"table:key"` `Text` join value into a record id (`Tag(8)`), so
  `get_ref` from a row that round-tripped through JSON/rhai renders
  `batch = batch:0jz7` instead of a quoted string that matches nothing, and a
  child inserted through the narrowed set stores a record link, not a string
  foreign key. Plain scalar strings pass through untouched.

## 0.6.7 — 2026-07-21

- Implicit-references review fixes: the idiom path descends each hop's *link
  field* (a relation named `owner` over a link field `batch` lowers to
  `batch.name`), not the relation's registry name — which could validate at
  build yet query a nonexistent field.
- The vista factory routes dotted spec columns (`batch.name:`) through the
  traversal import — a build-time-validated implicit reference instead of a
  dead ⟨batch.name⟩ literal lookup — and flags computed columns `calculated`
  in metadata; imported ones are additionally not orderable (the dotted name
  is a projection alias, not a field). Quicksearch skips imported columns
  (the escaped dotted identifier would silently never match).

## 0.6.6 — 2026-07-21

- Implicit references (`Table::with_active_columns`) lower into a native
  SurrealQL idiom path via the new `TableSource::traversal_path_expr` hook —
  each segment escaped on its own so `batch.golf_course.name` traverses the
  record links rather than looking up one `⟨batch.golf_course.name⟩` literal
  field. Multi-hop comes for free. The vista factory advertises
  `can_traverse_in_columns`.

## 0.6.5 — 2026-07-20

- `expr:` computed columns: a column's Rhai script now lowers into a
  server-side `(<expr>) AS <name>` projection, including traversal through
  record links (e.g. `ident("batch")["name"]`). The Rhai indexer that builds
  those paths (`t["col"]`) now escapes each segment separately instead of
  joining them into one literal identifier, so `batch.name` renders as a
  real traversal rather than a single escaped field name.
- `get_table_value` (single-record reads) now runs the table's own narrowed
  `select` instead of a bare `SELECT * FROM ONLY <id>`, so `expr:` columns
  project on the detail read path too, not just lists.
- A query-sourced table can key rows by a plain scalar (a `GROUP BY month`
  aggregate's id is text like `"2025-08"`); those rows now synthesize a
  `Thing` from the table name instead of being dropped for lacking a
  record-id-shaped id field.
- An `eq` condition on the id column coerces a string value (bare key or
  `table:key`) into a `Thing` before comparing — SurrealDB compares record
  ids by type, so a quoted string never matched. This is what lets a
  cross-persistence relation narrow a surreal table from a plain string held
  by another backend's row.

## 0.6.4 — 2026-07-16

- CBOR→JSON conversion is the shared `vantage-types` walker under a local
  `SurrealDialect`; tag rendering unchanged (record ids, compact datetimes/durations,
  UUIDs, decimals). `From<JsonValue>` no longer carries an `.expect()` panic path, and
  the commented-out legacy converters are gone.

## 0.6.3 — 2026-07-16

- Fixed `AnySurrealType`'s JSON conversion dropping CBOR tags. `From<AnySurrealType> for
  serde_json::Value` previously round-tripped through a plain `ciborium`/`serde` re-encode, which
  silently discards CBOR tags — a datetime (`Tag(12, [seconds, nanos])`, SurrealDB's compact
  encoding) surfaced as the raw `[seconds, nanos]` array instead of a timestamp, and record ids,
  UUIDs, decimals, and durations were similarly unformatted whenever this path was hit. The
  conversion now understands SurrealDB's tags directly, rendering the same textual form SurrealDB's
  own JSON API produces (an RFC 3339 string for datetimes, `table:id` for record ids, etc.).

## 0.6.2 — 2026-07-16

- Live subscriptions. `SurrealTableShell` implements `watch_vista` over
  surreal-client's new `LIVE SELECT`, mapping each `CREATE`/`UPDATE`/`DELETE`
  to a fine-grained `VistaChange`; a real-table vista advertises `can_subscribe`.
  Each create/update re-reads the row through the same `get_vista_value` path the
  initial snapshot uses, so a live update is byte-identical to the listing.
- Fixed `replace` (and so `ActiveEntity::save` on a fresh record) silently doing
  nothing. Since SurrealDB 2.0 a plain `UPDATE` on a non-existent record is a
  no-op; `replace`'s contract is create-if-missing, so it now renders `UPSERT`
  (new `SurrealUpdate::upsert()`).

## 0.6.1 — 2026-06-25

- `AnySurrealType` declares `null_when: ciborium::Value::Null`, so it implements `InvariantValue`
  (vantage-types 0.6.2) and participates in vantage-table's set-invariant enforcement.

## 0.6.0 — 2026-06-17

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No changes beyond 0.5.12.

## 0.5.12 — 2026-06-13

- `Identifier` escaping is now correct on SurrealDB 3.x. It picks up the `surreal-client` 0.5.2 fix:
  a `⟩` inside a column/field name is emitted as `\u{27E9}` (the previous `\⟩` was an invalid escape
  that failed to parse) and backslashes are doubled, closing an identifier-injection hole where a
  crafted `\⟩` could break out of `⟨…⟩` quoting. Verified against a live SurrealDB.

## 0.5.11 — 2026-06-13

- `similarity(expr, term)` and `time_group(expr, unit)` now bind their literal token as a query
  parameter instead of interpolating it into a single-quoted SurrealQL literal. A `term`/`unit`
  containing a `'` previously broke out of the literal and could inject SurrealQL — relevant because
  `similarity` is typically fed a runtime search term and both are exposed through the Rhai config
  layer. The token is now routed through the same CBOR `$_arg` binding as every other scalar.

## 0.5.10 — 2026-06-13

- `Identifier` escaping now routes through `surreal-client`'s shared `escape_identifier`, removing a
  weaker duplicate that didn't escape an embedded `⟩` (which could break out of `⟨…⟩` quoting) and
  only handled spaces and a short keyword list. Column/field names with special characters, leading
  digits, or empty names are now escaped consistently with record-id rendering.
- `Fx` now emits its built-in function name (e.g. `string::lowercase`) verbatim instead of through
  `Identifier`, so the qualifying `::` is no longer mistakenly `⟨…⟩`-quoted.

## 0.5.9 — 2026-06-07

### Added

- SurrealDB vendor vocabulary for the new Rhai-scripted reference traversal (requires the
  `rhai` feature, which now also implies `vista` + `vantage-vista/rhai`).
  - Per-reference `surreal: { rhai: "…" }` block (`SurrealReferenceExtras` / `SurrealRefBlock`):
    a script that builds the traversal target — conditions (including vendor expressions like
    `ident("client") == row.id`), order, and search — evaluated lazily with the parent `row`
    in scope, instead of the default foreign-key eq-condition path.
  - `surreal: { modify: "…" }` on a table block: a Rhai script applied to the *built* vista as
    a final step (exposed as `self`), so a script can narrow it with vendor expressions YAML
    can't represent. Composes with `table`/`rhai`/`base` and runs last.
  - `SurrealTableShell` overrides `register_rhai_extensions` (registers the Surreal engine
    vocabulary plus a `with_condition(<expr>)` builtin) and implements `add_raw_condition`,
    routing a boxed backend-native `Expr` through the type-erased condition path.

### Changed

- `register_surreal_engine!` is split so its registrations live in a reusable
  `register_surreal_onto(&mut Engine)`; the macro and `__create_engine` call it (no behavior
  change for existing engine call sites).

## 0.5.8 — 2026-06-03

- Query-sourced and derived vistas for SurrealDB, mirroring the SQL-backend features from PR #277:
  - `Table::from_select(db, alias, select)` creates a read-only table whose `FROM` clause is an
    arbitrary sub-`SELECT` instead of a physical table name.
  - `Table::derive_from(&base, alias, modifier, cols, rels)` derives a new table from an existing
    one, inheriting columns and relations via shared `Arc` refs. The modifier closure transforms the
    base `select()` (e.g. adding a `WHERE`).
  - YAML `rhai:` source — a vista backed by a Rhai-built `SurrealSelect` (read-only).
  - YAML `base:` + `inherit:` — derive from another vista by name, with optional `rhai:` transform
    (base select seeded into scope as `base` variable).
  - `clear_fields()` Rhai method — drops inherited fields for valid `GROUP BY` in aggregation
    transforms.
  - `SurrealTableBlock` gains `rhai`, `base`, and `inherit` fields; new `InheritBlock` struct for
    `columns`/`relations` selection.
  - Read-only flag: rhai-sourced and base-derived vistas have `can_insert`, `can_update`,
    `can_delete` set to `false`.

## 0.5.7 — 2026-06-02

- Tables can now be sourced from a sub-`SELECT` via `vantage-table`'s new `SelectSource`
  (`type Source = SelectSource<SurrealSelect>`), rendering `FROM (<select>) AS <alias>`.

## 0.5.6 — 2026-06-03

- Rhai expression primitives for building SurrealDB queries from scripts. Tier 1 shared vocabulary
  (`count`, `sum`, `avg`, `round`, `coalesce`, `cast`, `nullif`, `case_when`, `date_format`) plus
  Surreal-specific Tier 2 primitives (stats/collection fns, `graph()`/`recurse()`/`me`,
  `group_all`/`split`/`subquery`, `param`). Field paths via `ident("t")["col"]` with numeric and
  string indexers. Q5 closures (`.map`/`.fold`/`.filter`) take native Rhai `|l|` closures that bind
  to placeholder `$name` expressions and emit SurrealQL symbolically. 10-query golden suite
  (`v4_q01..v4_q10` + `v4_param`) renders byte-identical to normalized v4 statements via
  `examples/rhai_test`.

## 0.5.5 — 2026-06-02

- Rhai scripting DSL for building SurrealDB queries. Self-contained `rhai_engine` module with
  wrapper types, constructors, comparison operators, and select builder methods. Supports basic
  SELECT, SurrealDB-specific features (ONLY, VALUE, graph traversal via `arrow`/`back`), record IDs
  (`thing`), `$parent` references, and SurrealDB-namespaced aggregates (`count`, `math::sum`,
  `math::min`, `math::max`). Gated behind optional `rhai` feature flag. Includes golden file test
  runner with 4 smoke tests.

## 0.5.4 — 2026-05-31

- SurrealDB v2 seed defines order lifecycle status and cancellation fields.

## 0.5.3 — 2026-05-31

- Contained relations backed by native nested objects and arrays: an order's embedded `lines`
  surface as an editable sub-Vista and can traverse out to real tables (`line.product`). See the
  [contained relations guide](https://romaninsh.github.io/vantage/new-persistence/step9-contained-relations.html).

## 0.5.2 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.11 — 2026-05-23

- YAML `references:` blocks now build live traversals. `SurrealVistaFactory::build_from_spec`
  registers each `has_one` / `has_many` entry as a `with_one` / `with_many` on the underlying
  [`Table`](https://docs.rs/vantage-table/0.5.0/vantage_table/table/struct.Table.html), so
  `vista.get_ref("clients", &row)` returns a fully-typed child Vista — no Rust glue per relation.
- New
  [`SurrealSpecResolver`](https://docs.rs/vantage-surrealdb/0.4.11/vantage_surrealdb/vista/type.SurrealSpecResolver.html)
  (`Arc<dyn Fn(&str) -> Option<SurrealVistaSpec>>`) plus
  [`SurrealVistaFactory::with_resolver`](https://docs.rs/vantage-surrealdb/0.4.11/vantage_surrealdb/vista/struct.SurrealVistaFactory.html#method.with_resolver):
  pass in a name-to-spec lookup and child tables get their columns from the resolved spec at
  traversal time, not from a single pre-built registry.
- Many-to-many drops out of chained `has_many` / `has_one` traversal — no new YAML keyword needed.
  See `tests/7_vista_refs.rs` for `client → bakery → clients`.
- Without a resolver the references still parse and surface in
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html),
  but traversed children come back column-less; the next query then fails loudly.

## 0.4.10 — 2026-05-18

- Tracks [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/)'s
  schema-on-source refactor. `SurrealTableShell` now owns its
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html)
  and implements the new `columns` / `references` / `id_column` shell methods.
  `surrealdb.vista_factory().from_table(...)` / `from_yaml(...)` surface unchanged.
- Pins `vantage-vista = "0.4.10"`.

## 0.4.9 — 2026-05-17

- `SurrealTableShell` ships the full Stage 5 query surface:
  [`add_order`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_order)
  on any column (every column gets the
  [`ORDERABLE`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/flags/constant.ORDERABLE.html)
  flag),
  [`add_search`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_search)
  via the existing `search_table_condition`, and offset-style pagination
  ([`set_page_size`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.set_page_size) +
  [`fetch_page`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_page)
  /
  [`fetch_next`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_next),
  encoding the cursor as a 1-based page number).
- `SurrealDB::search_table_condition` now actually fans out across columns — OR of case-insensitive
  `string::contains(string::lowercase(<string>field), needle)` for every column, instead of the
  SEARCH-stub placeholder. Drives `Vista::add_search` end-to-end.
- Capabilities updated: `can_order`, `can_search`, `can_set_page_size`, `can_fetch_page`,
  `can_fetch_next` all `true`. The retired `paginate_kind` flag is gone — drop it from any direct
  `VistaCapabilities` construction.
- Pins `vantage-vista = "0.4.9"`, `vantage-table = "0.4.12"`.

## 0.4.8 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.7 — 2026-05-16

- `SurrealTableShell` implements
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref)
  and `get_ref_kinds`: row-based reference traversal at the Vista layer. The shell converts the CBOR
  parent row into `Record<AnySurrealType>`, calls `Reference::resolve_from_row` on the wrapped typed
  table, and re-wraps via `SurrealVistaFactory::from_table`.
- `SurrealDB::eq_value_condition` implemented via `SurrealOperation::eq`.
- Pins `vantage-vista = "0.4.7"`, `vantage-table = "0.4.10"`.

## 0.4.6 — 2026-05-14

- Drop the `arbitrary_precision` feature flag from the `serde_json` dependency. It enabled a global
  mode that wraps numbers as `{"$serde_json::private::Number": "..."}` objects, which broke ad-hoc
  JSON inspection and forced every consumer of vantage-surrealdb's `serde_json::Value` outputs to
  opt into the same flag. `preserve_order` and `raw_value` are retained.

## 0.4.5 — 2026-05-10

New opt-in
[`vista`](https://docs.rs/vantage-surrealdb/0.4.5/vantage_surrealdb/vista/struct.SurrealVistaFactory.html)
feature: build a [`Vista`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/struct.Vista.html) from
a typed `Table<SurrealDB, E>` or from YAML, with full read+write CRUD and server-side `eq`
push-down.

- `SurrealDB::vista_factory()` returns a
  [`SurrealVistaFactory`](https://docs.rs/vantage-surrealdb/0.4.5/vantage_surrealdb/vista/struct.SurrealVistaFactory.html);
  `from_table` and `from_yaml` both produce a `Vista`. `from_table` preserves the entity type so
  `with_expression` closures still typecheck.
- YAML `surreal:` block carries `table` (override the SurrealDB table name); per-column
  `surreal: { field }` aliases the field name. The `thing` / `record` column type maps to
  [`Thing`](https://docs.rs/vantage-surrealdb/0.4.5/vantage_surrealdb/thing/struct.Thing.html);
  `datetime` and `decimal` round-trip via `AnySurrealType`.
- Vista's string id boundary translates `"table:id"` straight to `Thing`; bare ids get prefixed with
  the wrapped table's name, so `vista.get_value("biff")` works the same as
  `vista.get_value("client:biff")`.
- [`TableShell::add_eq_condition`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/trait.TableShell.html#method.add_eq_condition)
  translates `(field, CborValue)` into `column.eq(value)` and pushes onto the wrapped table —
  `WHERE` is server-side.
- Capabilities: `can_count`, `can_insert`, `can_update`, `can_delete` all true. `can_subscribe`
  deferred to a later live-query pass.
- Off by default; non-vista users still don't depend on `vantage-vista`.
- Bug fix: `get_table_value` now treats `SELECT FROM ONLY ... NONE` (CBOR `Tag(6, _)`) as "no row"
  alongside the existing `Null` case, so missing-record lookups consistently return `None` instead
  of erroring downstream.

## 0.4.4 — 2026-05-09

- Pins `vantage-types` to `>= 0.4.2` so cargo can't resolve back to a pre-`RichText` 0.4.x.

## 0.4.3 — 2026-05-09

- `TerminalRender for AnySurrealType` now returns `vantage_types::RichText` (with semantic
  `Style::Muted` / `Success` / `Error`) instead of `String` + a separate `color_hint()`, tracking
  the [`vantage-types 0.4.2`](https://docs.rs/vantage-types/0.4.2/) trait change.

## 0.4.2 — 2026-04-19

- Patch bump in the 0.4 release line.
