# Changelog

## 0.22.0 — 2026-12-26

- A column can be a `duration` (`TimeDelta` in Rust) on Postgres (`interval`) and MySQL (`TIME`). It takes `2h45m`, `PT2H45M` or `02:45:00`, refuses a bare number, and filters, sorts and totals by length. Totals are durations, and the sum over no rows is a zero duration. A duration can't be the id column or have a `nested_path`.
- In scripts, a `Duration` can be given to `sql::expr`, to an operator and to a rule's `where`. A rule's `where` on a duration column takes `"2h"` too, and refuses empty text: match NULL with `null()`. A duration column of a contained relation is refused, as in `t.ref("lines").where("took", "2h")`: its records are JSON, where a rule can't compare by length. Keep its seconds in an `int` column.
- **Breaking:** Postgres reads an `interval` as a duration also where the column isn't declared. An interval with months, or an infinite one, fails the read; it was null. A day is 24 hours. Lengths finer than a microsecond are cut.
- MySQL holds up to 838:59:59 either way; a longer value is refused before the write. A total may be longer. Declare the column `TIME(6)` to keep fractions of a second.
- MySQL doesn't keep units in an expression, so one that mixes a duration with a number is refused, with what to write instead. `CASE`, `IF`, `coalesce`, window functions, `ADDTIME` and `SUBTIME` over durations work. Raw SQL text isn't checked.
- SQLite has no duration type. A `type: duration` column fails the load, and a duration given as a parameter is refused: declare `int`, and store and pass `.seconds`.
- **Breaking:** on MySQL, a `TIME` that is negative or 24 hours or more, in a column not declared `duration`, is an error saying to declare it. One that can't be decoded is an error too; it was null.
- **Breaking:** `MysqlDB::aggregate` needs a `'static` column type, and gives a duration for a column declared as one.
- **Breaking:** `PostgresTypeVariants` and `MysqlTypeVariants` have a `Duration` variant. Add an arm to a `match` that lists them all. The public functions of `rhai_engine` that build expressions need the value type to implement `From<ciborium::Value>`.

## 0.21.6 — 2026-12-22

- `Vista::lock()` on a table over a query (`rhai:` or `base:`) is refused on SQLite, PostgreSQL and MySQL, with `lock() can't lock the rows of a table over a query; lock the table the query reads`. Lock the table the query reads instead. MySQL locked none of the rows behind the query and gave no error.

## 0.21.5 — 2026-12-17

- Fix: on PostgreSQL, a patch of a row that holds a timestamp, in a table with a rule checked on write, failed with "incorrect binary data format in bind parameter" once the same rule had checked an insert. The rule check now binds a stored value with its column's type, as it does a written one.
- A MySQL import gives its before-insert hooks each row's id (vantage-table 6.2.0).

## 0.21.4 — 2026-12-17

- Relations joined by several keys work in dotted columns, roll-ups and relation expressions, and a dotted column back into the same table reads the related row instead of NULL (vantage-table 6.1.0). No code change in this crate; the shared tests cover both on SQLite, PostgreSQL and MySQL. Requires vantage-table 6.1.0.

## 0.21.3 — 2026-12-16

- Rhai: `table.sum(c)`, `table.avg(c)`, `table.min(c)`, `table.max(c)` and `table.count()` in an `expr:` script give a total of the rows the list matches: the table's conditions, access rules, filters and search, without its order and page, so a window at row 1,500 carries the same total as the first page. `c` may be an expression column; an unknown column fails the load with ``table.sum("c"): `<table>` has no column `c` ``, and a column totalling itself fails through the cycle check. `get_sum_query` and its siblings are unchanged, and still take the table's page.
- Fix: a relation's `where` on a child's expression column read the child unjoined to the row, so a `table.sum` in that column totalled every child row; it now totals the row's own children, as reading the column through the relation already did.
- Fix: on PostgreSQL and MySQL a `SUM` kept only the whole part. `as_sum` (and so `get_sum`, `get_sum_query`, roll-ups and `table.sum`) cast it to `BIGINT` / `SIGNED`, so 411,675.45 came back as 411675. It is now sent uncast: a decimal or float sum keeps its fraction, and an integer column still returns an integer. A row cell in a column declared `int` (`i64`) that holds a whole decimal, such as MySQL's `DECIMAL` sum of an `INT` or PostgreSQL's `NUMERIC` sum of a `BIGINT`, reads as an integer; a fractional or out-of-range value stays a decimal. `i64` reads a whole decimal (`411`, `411.00`), so `get_sum(..).try_get::<i64>()` still works. `i32`, `i16` and `u32` don't: a MySQL `SUM` read as one of those, or an `#[entity]` field of that type over it, is now `None` / a conversion error.

## 0.21.2 — 2026-12-12

- MySQL vistas advertise `Capability::Binary`: a `type: binary` column (a `LONGBLOB`) reads and writes its bytes, a list never names it, and text written into it is refused, as on SQLite and PostgreSQL.

## 0.21.1 — 2026-12-12

- Fix: a vista condition `in` over an empty list picks no row, and `not in` over an empty list picks every row. PostgreSQL and MySQL were sent `"col" IN ()`, a syntax error, so a web client's `where({ ticket_id: [] })` failed the whole read.
- Fix: `t.where(..).where(..)` in a relation rule failed with `Function not found: where`; chained calls now mean `and`.

## 0.21.0 — 2026-12-07

- PostgreSQL: a dotted condition into a declared `json` column (`payload.data.type = "image.uploaded"`) is read in SQL, `"payload" -> 'data' ->> 'type' = $1`, the value compared as its text, so `size = 5` matches the JSON number 5 and an absent key is NULL. Equality, `is`, `in` and `like` are lowered; an ordering, a key that isn't a plain JSON key, a column declared with a dot in its name (an imported one), and every dotted condition on SQLite and MySQL are refused as before, for the caller to evaluate.
- `t.ref(rel)` in a closure takes a contained relation (`with_contained_many` / `with_contained_one`): `t.ref("tags").where("name", "urgent").exists()` is `EXISTS (SELECT 1 FROM jsonb_array_elements(…) e WHERE e ->> 'name' = $1)` on PostgreSQL, over the array the column holds (its one object, for `contains_one`); a column holding anything else holds no records. `where` takes `eq`, `is`, `is_not` and `in`, compared as text; other aggregates, `order_by` and `limit` are refused. SQLite and MySQL refuse a contained relation in a closure. `register_relations` requires the new `ContainedSql` trait, which every dialect implements. A contained relation's host may be a path into a JSON column (`payload.tags`, read as `"payload" -> 'tags'`), and a contained record that declares no columns takes a `where` on any field.

## 0.20.0 — 2026-12-03

- YAML `type: binary`: a column of bytes (`BYTEA` on PostgreSQL, `BLOB` on SQLite), read and written as CBOR bytes. NULL reads as NULL. Text written to it is refused as an invalid value, "`content`: expected bytes, got …", not stored as its UTF-8. `type: bytes` is still a byte count.
- SQLite and PostgreSQL vistas advertise `Capability::Binary`. MySQL binary is not enabled yet: its vistas don't advertise it until its binary tests have run.
- A refused value in a typed-write error is cut to 32 characters.
- A list, a window and the previewed SELECT leave binary columns out of the query, so listing rows reads no blob; a get of one row reads them. Requires vantage-vista 3.5.0.

## 0.19.0 — 2026-12-03

- Rule scripts take `or(a, b, …)` and `and(a, b, …)` (1 to 8 arguments, or an array), returning a parenthesised condition: `or(t.ref("assignees").where("user_id", session.uid).exists(), t.where("name", "public"))`. Each argument is checked to be a condition while the rule loads, so `or(a, true)` and an empty array fail the load.
- A relation's `where` takes `in`: `t.ref("members").where("role", "in", ["admin", "owner"])`. An empty list matches nothing.
- `t.where(column, value)` and `t.where(column, op, value)` (`eq`, `is`, `is_not`, `in`) on the row inside a rule closure, for use in `or()` / `and()`.
- An insert into a table whose rule reads a relation is checked against the stored row at commit, so a block can insert the row and its link in either order. Outside a transaction the insert runs in its own and is rolled back when the row doesn't fit. A refusal is the usual `outside_set` conflict. Patches and tables without a relation rule are still checked before the write. A row such an insert writes but can't read the id of (an id that comes back NULL) makes the commit fail, even when the caller catches the insert's error.
- Fix: on PostgreSQL, patching a row whose stored value is NULL under a rule that compares that column (`where("is_template", "is_not", true)`) failed with `operator does not exist: text = boolean`; the NULL is now typed as the column.
- `register_relations` requires `T::Condition: Into<Expression<T::Value>>`; the SQLite, PostgreSQL and MySQL condition types all have it. Requires vantage-vista 3.4.0.

## 0.18.6 — 2026-11-28

- A vista condition quotes its column for every operator, so `where("default", true)` on a column named after a keyword no longer fails on PostgreSQL, MySQL and SQLite. Before, only `like` quoted it.
- The errors for a write outside a conditioned table's set (a record that doesn't belong, a patch that moves the row out, a patch of a row the set doesn't hold, an id held by a row outside it) carry the context `outside_set` with the table's name. Kinds and messages are unchanged.
- Rule scripts on SQLite, PostgreSQL and MySQL take `table.where(|t| t.ref("members").where("user_id", session.uid).exists())`, the same as `where_expr(|t| …)`, which stays as an alias. Data handles take it through vantage-vista 3.3.0, now required.

## 0.18.5 — 2026-11-27

- A vista condition with a datetime against a `date` column, on SQLite, PostgreSQL and MySQL: the operand becomes its UTC date, so `where("due", "lte", now + 7 days)` lists and counts the rows due by that day, `lt now` excludes today, `gte now` includes today and `eq now` matches today's rows. Before, the condition was refused with ``due: '…T15:33:06Z' doesn't fit type `date` ``. Datetime text (`"2026-12-04T15:00:00Z"`) on a `date` column is still refused, as is a write of a datetime carrying a time of day.

## 0.18.4 — 2026-11-27

- JSON keys may hold `@` (`sr@latin`, `sr@Cyrl`), in `sql::json` / `sql::json_raw` and in a `nested_path` key: letters, digits, `_`, `-` and `@`; quotes, backslashes, `.` and `{}` stay refused. SQLite now quotes a key that isn't an identifier (`$."sr@latin"`, `$."en-US"`), as MySQL does; PostgreSQL writes it as a string literal.
- A `nested_path` column saved as null removes its key from the JSON host (vantage-table 6.0.0), on SQLite, PostgreSQL and MySQL; before, the host kept `"key": null`. Writes stay read-merge-write, one UPDATE per record.
- Rhai: `table.column(name)` in an `expr:` script: an expression column's expression (a `nested_path` column's JSON read, another `expr:`), else the stored column by its stored name; an unknown name is refused with ``table.column("<name>"): no such column``. `sql::coalesce(table.column("name_de"), table.column("name_en"))` falls back from one translation to another, and a relation's `field`, `join_concat` and `order_by` over such a column inline its expression.
- A `nested_path` host written whole keeps keys no nested column reads (`name = {en_US, fr_FR}`), and Validate hooks see a nested column's new value (vantage-table 6.0.0).
- A vista sort on an expression column orders by its expression, as a condition and a quicksearch already compare it, on SQLite, PostgreSQL and MySQL. Before, ORDER BY named the SELECT alias, which isn't there when the projection leaves the column out.
- `build_from_spec_in(spec, cx)` on SQLite, PostgreSQL and MySQL: `lazy:` columns compile on the context's script host, on the root table, its reference targets and its `base:` table. Requires vantage-table 6.0.0.
- A table whose id is an expression declared an integer type (`type: int`, `expr: '"a" * 1000000 + "b"'`) binds the id as an integer on PostgreSQL and SQLite, so a row reads, patches and deletes by the id its insert returned. Before, PostgreSQL failed with `operator does not exist: integer = text` and SQLite found no row.
- A vista condition (`=`, `>`, `in_set`, `like`, …) and a quicksearch on an `expr:` column put the column's expression in WHERE, on PostgreSQL, MySQL and SQLite: `where("mine", true)` over `table.ref("assignments").where("user_id", session.uid).exists()` filters by the `EXISTS`. Before, PostgreSQL and MySQL failed with `column "mine" does not exist`, since SQL has no SELECT alias in WHERE. ORDER BY keeps the alias.
- Vista conditions `"is"` / `"is_not"` are NULL-safe: `IS NULL` / `IS NOT NULL` for `null()`, and `IS [NOT] DISTINCT FROM` on PostgreSQL, `IS [NOT]` on SQLite and `<=>` / `NOT (… <=> …)` on MySQL for a value. `where("is_template", "is_not", true)` matches false and NULL. A rule's `where` takes them too (`TableSource::is_value_condition`), and so does a relation's `table.ref(…).where(col, "is", null())` in an `expr:`; `where(col, ())` there is refused like the vista's.
- `nested_path: name.en_US` on a spec column (vantage-vista 3.2.0): the column reads key `en_US` of the JSON column `name` (`"name" ->> 'en_US'` on PostgreSQL, `JSON_EXTRACT` on SQLite, `CAST(JSON_UNQUOTE(JSON_EXTRACT(…)) AS CHAR)` on MySQL, whose JSON functions answer in a binary collation), filters and searches on it, and a patch or insert through it writes only that key, keeping the others. The host's `contains_one` is unlisted; a host the spec doesn't declare is added as a hidden `json` column. A path is one key below its host, the key letters, digits, `_` and `-`. A nested column stored under another name (`sqlite: { column: … }` differing from its path), a host stored under another name, and a `nested_path` column on a `base:` vista are refused when the table loads.
- A table flagged `with_text_id` binds an expression id as text even when the id is declared an integer.

## 0.18.3 — 2026-11-23

- Rhai: `sql::concat([parts])` and `sql::concat_ws(sep, [parts])` join text per dialect (`||` or `CONCAT`). A part is an `sql::ident`, an expression, or a string bound as a value, or a number or bool bound as its text (`5` → `"5"`, `true` → `"true"`), so Postgres joins it, never SQL text; anything else is an error naming its type and position. A NULL part makes `concat` NULL; `concat_ws` skips it.
- SQLite `Concat::ws` skips NULL parts, as `CONCAT_WS` does on PostgreSQL and MySQL: it renders `SUBSTR(COALESCE(sep || a, '') || …, LENGTH(sep) + 1)` instead of `a || sep || b`. On SQLite and PostgreSQL a compound part (`sql::expr("{} + {}", …)`) is grouped as one `||` operand, since SQLite's `||` binds tighter than `+`.

## 0.18.2 — 2026-11-23

- MySQL quotes a JSON path key that isn't an identifier (`$."en-US"`). `sql::json` accepts `-` in keys, which MySQL read as a broken path, as it did a key starting with a digit.
- Rhai: a relation's `.limit(n)` refuses a negative `n`; SQLite read `-1` as no limit, PostgreSQL and MySQL failed the query.

## 0.18.1 — 2026-11-23

- `WHERE` and `HAVING` wrap a condition holding `OR`, `XOR` (as words, any spacing) or `||` when other conditions join it, on SQLite, PostgreSQL and MySQL. A raw `a OR b` (a relation's `where(expr)`, a rule's `with_condition`, `where_expr`) next to a relation's correlation or a table's own conditions read `b` rows outside the set. Queries without such a condition render as before.

## 0.18.0 — 2026-11-23

- Expression ids on SQLite, PostgreSQL and MySQL: the insert ends in `RETURNING (<id expression>) AS <id>` (MySQL reads the row back by its values), a duplicate settles to `Existed` by the record's values, and a NULL computed id is an error naming the table. An insert that never reached the database (no pooled connection) is not settled; it stays `Unavailable`. By-id reads and writes compare the expression; a patch that would change the computed id is a Conflict, refused before the UPDATE. The vista shell's insert without an id reports `Existed` for such a table.
- Relation expressions on SQLite, PostgreSQL and MySQL: `join_concat` renders `group_concat` / `string_agg … ORDER BY` / `GROUP_CONCAT … ORDER BY … SEPARATOR`, `join_json` renders `json_group_array` / `json_agg … ORDER BY` / `JSON_ARRAYAGG` over the rows in order, both `""` and `[]` over no rows. `MysqlDB::connect` raises `group_concat_max_len` on each connection, so a list isn't cut at 1024 bytes. A roll-up of a child's expression column aggregates the expression instead of being refused.
- Rhai: `sql::json(expr, path)` (a key or a list of keys, as text) and `sql::json_raw(expr, path)` (raw JSON), over `JsonExtract`. Path keys are letters, digits, `_` and `-`; anything else is refused, since keys are written into the SQL.
- Rhai: `eval_column_expr(code, table, env)` per dialect (`sqlite::vista::rhai_source`, `postgres::…`, `mysql::…`) evaluates an `expr:` script; with `table` in scope the script builds relation expressions: `table.ref(name)`, `.where(col, value)`, `.where(expr)`, `.order_by(col[, "desc"])`, `.limit(n)`, then `count`, `sum`, `min`, `max`, `avg`, `exists`, `first`, `join_concat`, `join_json` or `field`.
- `expr:` columns in SQLite, PostgreSQL and MySQL specs, `base:` specs included: the script runs when a query includes the column, with the table as `table`; `Table::check_expressions` (the factory's load check) runs it once.
- SQLite and PostgreSQL vistas take native conditions (`Capability::NativeConditions`), as MySQL's do: the dialect's condition or a query expression; `self.with_condition(<expr>)` in their scripts.
- `where_expr(|t| …)` on data handles and rule tables, on SQLite, PostgreSQL and MySQL. `rhai_engine::relation::register_relation_vocab` registers the relation vocabulary of every enabled dialect for a data-script host.

## 0.17.1 — 2026-11-23

- A roll-up of a child's expression column aggregates the expression (vantage-table 5.2) instead of being refused.

## 0.17.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<…>` on SQLite, PostgreSQL and MySQL, and
  the vista shell's `insert` returns `(String, Inserted<CborValue>)`. Use `.into_record()` for the
  row.
- An insert reports `Created`, or `Existed` with the stored row when the id is already in the set.
- Errors are `Unavailable` when the database couldn't be reached or the pool had no connection
  (IO failure, pool timeout or closed, worker crash), including on begin, commit, connection
  acquire and MySQL import. Errors the database returned (constraints, bad values) are not. A
  MySQL insert that lost its connection after writing the row is not marked, so a retry can't
  store it twice under a new id.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 0.16.1 — 2026-11-21

- Fix: a `json` field of a contained record was stored on SQLite and MySQL as JSON text inside the
  host's JSON (`{"meta":"{\"x\":1}"}`), so it read back as a string. A `json` value now stays a
  map or array until the binder writes its text, and nests as `{"meta":{"x":1}}`.

## 0.16.0 — 2026-11-21

- PostgreSQL `postgres: { listen: [...] }` names the tables whose `{table}_changed` NOTIFY channel
  invalidates the vista, so query-sourced vistas and ones reading other tables update live. Listing
  a table makes the vista advertise `Subscribe` without `with_notify`; a query-sourced vista stays read-only.
- PostgreSQL watches share one `LISTEN` connection per data source. Each watch used to hold a pool
  connection, so about a dozen open lists timed out every query.

## 0.15.1 — 2026-11-21

- Requires sqlx 0.9.1, whose bundled SQLite (libsqlite3-sys 0.40) is past RUSTSEC-2026-0459.
  With 0.9.0 allowed, a project's lock could keep libsqlite3-sys 0.30.1.

## 0.15.0 — 2026-11-21

- YAML column type `json`: a map or an array as one value, unchecked inside. A write takes the map
  or array, or JSON text holding one; a scalar is refused. SQLite and MySQL store JSON text,
  PostgreSQL binds `jsonb` (so a `jsonb` column stores it natively and a text column its JSON
  text), MySQL `JSON` columns store it natively. A read gives back the map or array: text in a
  `json` column is parsed, and text that isn't a JSON object or array fails the read naming the
  column and the text's length, not the text. PostgreSQL gains a `Json` type variant.
- Contained relations: writes to a host column go through the contained table (vantage-table
  4.2.0). The drivers decode JSON text or a parsed map into its records; SQLite writes the host back
  as JSON text, MySQL and PostgreSQL as a JSON value.
- Requires vantage-table 4.2.0.

## 0.14.0 — 2026-11-20

- PostgreSQL reads dates, times and instants in the carrier forms of `vantage_types::temporal`:
  `timestamp` and `timestamptz` both as `Tag(0, "2026-11-19T16:01:00.000000Z")` (a `timestamp
  without time zone` holds UTC by convention, as Odoo writes it), `date` as `Tag(1004)`, `time`
  as `Tag(101, "16:01:00.000000")`. Before, `timestamptz` read as `… 16:01:00+00`, `timestamp`
  as naive text, `date` as `Tag(100)`, `time` without its fraction.
- PostgreSQL binds any accepted form of a date, time or instant as the real type (offsets, naive
  text, `HH:MM`, `Tag(100)` and `Tag(1004)` dates, SurrealDB's `Tag(12)`), and the chrono types
  read and write the carrier forms.
- SQLite stores dates, times and instants as the fixed-width carrier text, so conditions and
  `ORDER BY` compare by value: `ts > "16:01:00"` used to select nothing, and `…00.500Z` sorted
  before `…00Z`. It reads every text form another program may have left (`T` or a space,
  offsets, short fractions, `HH:MM`) in the carrier forms; a `DateTime<FixedOffset>` reads back
  as its UTC instant.
- MySQL reads and binds the carrier forms the same way. It binds MySQL's own text with six
  fraction digits (`2026-11-19 16:01:00.000000`), since MySQL refuses the carrier's `Z` and drops
  the fraction of a typed parameter stored into `VARCHAR`. `DATETIME` and `TIMESTAMP` hold UTC
  (the session runs at `+00:00`).
- Tests: PostgreSQL runs `contract::check_temporal` over a `timestamp without time zone` and a
  `timestamptz` column, SQLite and MySQL over their own types.

## 0.13.2 — 2026-11-19

- Tests: SQLite, PostgreSQL and MySQL run `contract::check_list_condition`.

## 0.13.1 — 2026-11-19

- Fix: a replace (and an upsert on a table without write hooks) only ever writes the row with
  the given id. With a UNIQUE `email`, replacing `c` with an email row `b` already holds used to
  update row `b` on MySQL (`ON DUPLICATE KEY UPDATE` fires on any unique key) and delete row `b`
  on SQLite (`INSERT OR REPLACE` drops every clashing row). It now fails with the duplicate-key
  error and leaves `b` alone, as Postgres already did. MySQL looks the id up and runs an `UPDATE`
  or an `INSERT`; SQLite uses `INSERT … ON CONFLICT (id) DO UPDATE`.
- SQLite writes (insert, replace, patch) run as `INSERT OR ABORT` / `UPDATE OR ABORT`, so a
  UNIQUE column the schema declares `ON CONFLICT REPLACE` fails the write instead of deleting
  the row that holds the value.
- On SQLite, a replace of a stored row keeps the stored value of a column the record leaves out,
  as on Postgres and MySQL. Before, `INSERT OR REPLACE` reset it to the column default.

## 0.13.0 — 2026-11-17

- `sqlite::vista::register_rule_conditions` and `postgres::vista::register_rule_conditions`:
  access-rule scripts on SQLite and Postgres take `table.with_condition(sql::expr(…))`, as MySQL
  rules do. `register_sqlite_onto` and `register_postgres_onto` register the dialect's `sql::`
  vocabulary onto an existing engine, like `register_mysql_onto`.
- The Rhai query vocabulary has `or_` and `and_` on expressions:
  `(sql::ident("a") == 1).or_(sql::ident("b") == 2)` renders `("a" = 1 OR "b" = 2)`.
- Fix: in an engine with the `sql::` vocabulary, `==`, `!=`, `<`, `>`, `<=` and `>=` build SQL
  only when an operand is a builder expression or identifier. Plain values compare to a bool as
  Rhai compares them, so `["a", "b"].contains("a")` is `true` again and `() == "x"` is `false`.
  Before, a rule hook comparing plain values got an expression back or an error.
- A trigger or procedure refusing a write (SQLite `RAISE(ABORT, …)`, Postgres `RAISE EXCEPTION`,
  MySQL `SIGNAL SQLSTATE '45000'`) fails as an invalid value carrying the database's message,
  with `refused_by = "database"`, instead of a generic query failure.

## 0.12.4 — 2026-11-16

- No dead-code warnings when built without `mysql` and `vista`: the executor helpers only the
  MySQL import uses are compiled with those features.
- Requires vantage-table 4.0.0. Roll-up columns are built when a query is built, and only for
  the columns it selects; a roll-up over the table's own relation aliases the child
  (`"employee" AS "employee_rollup"`), so it aggregates another column correctly. Counts, sums
  and related-value subqueries select only the column they need.
- SQLite reads columns declared `date`, `time`, `datetime` and `timestamp` as typed values
  (`Tag(100)`, `Tag(101)`, `Tag(0)`), the mirror of what a write takes, as Postgres and MySQL
  do. Legacy text forms in the database read typed too; text that is no such value fails the
  read with the column and value named. Nothing is rewritten on read.
- Time and timestamp columns on SQLite, Postgres and MySQL take minute precision (`09:30`,
  `2026-12-10 09:30`).
- A condition on a temporal column takes its value through the write coercion, so
  `at > "2026-11-01 00:00:00"` compares instants, not text, and a value that is no date is the
  write's error. `SqlTableShell::comparable_condition` gives the same typed value, so in-memory
  matching agrees with the database.

## 0.12.3 — 2026-11-14

- A SQL Vista takes `add_order` (`ORDER BY a, b`): later columns break the ties of the first, so a
  Rhai `.sort("a").sort("b")` sorts by both. Requires vantage-vista 2.11.0.

## 0.12.2 — 2026-11-13

- Test only: the YAML column-flags test also covers a derived spec that picks an `auto` id column.
  No library change.

## 0.12.1 — 2026-11-13

Requires vantage-table 3.8.0.

- Fix (VAN-389): a YAML spec id column flagged `auto` marks the Vista id `Auto`, so a scripted
  insert can leave the id out (SQLite, Postgres and MySQL). A `base:` vista keeps the base's
  auto id, unless its `id_column` names another column.

## 0.12.0 — 2026-11-11

- Typed writes on SQLite, PostgreSQL and MySQL. `coerce_column_value` types a written value by
  the column's declared type and the binder receives that typed value: `"2026-12-10"` binds as a
  date, `"42"` as an integer, an empty string on a typed column as a typed NULL. A value that
  does not fit is `ErrorKind::InvalidValue` ("`due`: 'next week' doesn't fit type `date`") and
  nothing is written.
- Binders never bind NULL for a non-null value. PostgreSQL no longer binds NULL for a datetime
  it cannot place: text with an offset binds `DateTime<Utc>`, naive text `NaiveDateTime`, anything
  else is an error. PostgreSQL `text[]` and `int4[]` values bind as arrays, and untyped maps and
  arrays as `jsonb` (MySQL: JSON text). Unknown tags on undeclared columns are errors on all
  three drivers; PostgreSQL and MySQL used to bind NULL. The PostgreSQL and MySQL `bind`
  functions return `Result`.
- Fixed: on PostgreSQL, unparseable datetime text sent `parse_naive_datetime` and
  `parse_datetime_utc` into endless mutual recursion, in `try_get` reads as well as writes.
- One type vocabulary list for the vista factory and the hook: int, float, bool, string, decimal,
  date, time, datetime/timestamp and `bytes`. `bytes` is an integer byte count (i64); `binary`
  is `Vec<u8>`, available to typed tables. `duration` is refused at load as unsupported by the
  SQL drivers. New `Vec<u8>` type impls for the three dialects decode only CBOR bytes, not text.
- `SetWrites::absent` takes `(table, column)` and gets its typed NULL from the hook; the
  PostgreSQL `CAST(NULL AS ...)` override is gone.
- Requires vantage-table 3.7.0, vantage-types 1.1.0 and vantage-core 1.3.0.

## 0.11.0 — 2026-11-10

- Moves to sqlx 0.9. `SqliteDB::new`, `PostgresDB::new`, `MysqlDB::new` and `pool()` take and
  return sqlx 0.9 pools, so a caller that builds its own pool needs sqlx 0.9 too. MySQL no
  longer pulls in `rsa` (RUSTSEC-2023-0071): sqlx 0.9 makes it opt-in through `mysql-rsa`.
  `libsqlite3-sys` stays at 0.30.1, as sqlx 0.9 allows nothing past 0.37, so RUSTSEC-2026-0459
  remains until sqlx raises it.

## 0.10.7 — 2026-11-07

Requires vantage-table 3.5.0.

- The vista's upsert goes through `Table::upsert_value`: an insert of a missing row, a replace of
  a stored one, each with its own hooks.
- SQLite, Postgres and MySQL take `Table::with_rollup` roll-up columns from vantage-table's
  default: a correlated subquery per column. The selects gain `as_avg` (`AVG(column)`), and
  `try_related_correlated_condition` wraps `related_correlated_condition`, which `get_subquery_*`
  now call. Requires vantage-expressions 1.3.0.
- Postgres and MySQL no longer cast `AVG` to an integer (`CAST(AVG(x) AS BIGINT)` read the mean
  of 1 and 2 as 1); it reads as a decimal. `SUM` keeps its cast.

## 0.10.6 — 2026-11-01

- A reference target over a query (`rhai:` or `base:`) is read-only. `from_table` built it with
  write capabilities, so a write through the reference reached the underlying table (VAN-461).

## 0.10.5 — 2026-10-31

Requires vantage-vista 2.6.0.

- The SQL transaction sits on the shared `TxSlot`, the same one MongoDB and SurrealDB use. No
  change in behaviour.

## 0.10.4 — 2026-10-30

Requires vantage-vista 2.5.0 (dev-dependency).

- Tests only: SQLite, Postgres and MySQL run `check_atomic_rhai`, the shared test for `atomic`
  blocks in Rhai.
- The transaction test fixtures take a table prefix, so the two shared tests don't collide on the
  same tables.

## 0.10.3 — 2026-10-29

Requires vantage-table 3.2.0 and vantage-vista 2.4.0.

- Postgres, MySQL and SQLite datasources take part in a `Transaction`. `in_transaction(&tx)` gives
  a datasource that joins `tx`, and `tx_key()` is the key it joins under. `BEGIN` is sent on first
  use; SQLite uses `BEGIN IMMEDIATE`. A commit after any failed statement rolls back and returns
  an error.
- `lock()` reads `FOR UPDATE` on Postgres and MySQL. On SQLite it does nothing: `BEGIN IMMEDIATE`
  already holds the write lock.
- MySQL import and insert-without-id run on the transaction's connection.
- `PostgresDB::new` and `MysqlDB::new` build a datasource from a pool.
- vantage-vista is now always a dependency, so the `vista` feature is empty. It stays for
  existing feature lists.

## 0.10.2 — 2026-10-26

- Tests of one behaviour are folded into one test each, the same across the MySQL, Postgres and
  SQLite suites (type round-trips, aggregates, inserts, references, value sets), and tests another
  test already covers are dropped: 788 tests become 611 with the same coverage. No API or behaviour
  change.

## 0.10.1 — 2026-10-25

- Tests whose assertions other tests already make are dropped. No API or behaviour change.

## 0.10.0 — 2026-10-18

Requires vantage-table 3.0.0 and vantage-vista 2.1.0.

### Breaking changes

- `MysqlTableShell` is `SqlTableShell<MysqlDB, E, MysqlVistaFactory>`: the shell holds its whole
  factory, so scripts it runs inherit the factory's resolver and injector. Code that names the
  alias with its default parameters is unaffected.

### Other changes

- `with_injector(TableInjector<Db>)` on the SQLite, PostgreSQL and MySQL vista factories. The
  injector runs on the root table, each reference target, each `base:` table, and tables built
  in `modify:` and reference scripts.
- `in_values_condition` builds `col IN (v1, v2)`; an empty list renders `col IN (NULL)` and
  matches no row. `describe_condition` and `condition_column` are implemented.
- The shells' `count` and `watch` run the table's `BeforeSelect` hooks first.
- Writable SQL vistas advertise `writes_reach_hooks`.
- `mysql::vista::register_rule_conditions(engine)` (`rhai` feature): the `sql::` vocabulary and
  `table.with_condition(<expr>)` for rule scripts, which narrows the table by a `MysqlCondition`
  built as a `modify:` script's is. SQLite and Postgres have no `modify:` vocabulary and get no
  rule `with_condition`; there it is "function not found".

## 0.9.1 — 2026-10-15

- The in-crate unit tests move to the blackbox suite under `tests/`, duplicate tests are dropped,
  and public behaviour the docs promise but nothing tested gets a test. No API or behaviour change.

## 0.9.0 — 2026-10-14

### Breaking changes

- The SQLite, PostgreSQL and MySQL shells implement `TableShell` 2.0: `fetch_page`, `fetch_next`
  and `set_page_size` are gone, `fetch_window` returns a `Page`, and no SQL vista advertises
  `Cursor`.
- `SqliteTableShell`, `PostgresTableShell` and `MysqlTableShell` are aliases of one generic
  `SqlTableShell<DB, E>`.
- `SqliteSpecResolver`, `PostgresSpecResolver` and `MysqlSpecResolver` are removed;
  `with_resolver` takes `Arc<dyn SpecResolver<XVistaSpec>>`. A closure passed there needs an
  annotated parameter (`|name: &str| ..`).
- The `DriverBlockArgs` trait is removed from `{sqlite,postgres,mysql}::vista::spec`.
- Join traversal is strict: the target must declare the join column (a has-many's foreign key).
  A join that can't narrow its target is an error naming the relation and the column.
- A condition or order on an undeclared column is an error, and the shell is left unchanged.
- A dotted column, whether a nested path or an imported column such as `author.name`, is refused
  as `Unimplemented` ("this shell doesn't evaluate a dotted path"), so `Vista::with_query` hands
  it back in the residual.
- `get_ref` on an undeclared relation is "unknown relation (relation: x)", still `is_not_found()`.
- `get_ref(rel, None)` on a contained relation returns the bare target without write
  capabilities; it was `IncorrectUsage`.
- A `rhai:` or `base:` vista advertises no writes, and Vista refuses them before the shell.
- `insert(None)` reads the stored row back through the set and errors when it can't; it returned
  the record as sent.
- `preview()` is `{query}`: the SELECT with every condition in it. The driver name is
  `vista.driver_name()`.
- Rhai query scripts call free functions through one `sql::` namespace for all three dialects
  (`sql::select()`, `sql::ident("x")`, `sql::window()`, `sql::case_when()`, …): in `rhai:` and
  `base:` sources, `mysql: { modify }`, `mysql: { rhai }` reference scripts and
  `mysql::vista::eval_select`. A bare call is "Function not found".
- The `table("x")` alias for `ident` is removed; write `sql::ident("x")`.
- `register_constructors!`, `register_select!` and `register_window_case!` take the namespace
  after the engine. `register_engine!` is unchanged.
- A MySQL script's `table(name)` for a name the spec resolver doesn't know is `is_not_found()`.
- A `mysql: { rhai }` reference build-script without the `rhai` feature fails the build.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is. A table with
  `name` flagged no longer searches every column.
- A spec reference with `keys:` narrows on every declared key; only `foreign_key` was used before.

### Other changes

- Vista 2.0 driver cleanup: one generic spec builder for the three dialects, with `base:` handled
  one way through `resolve_base_spec`.
- Spec references lower through `ReferenceSpec::to_reference`, and column-level `references:`
  reach the vista metadata as has-one references.
- A YAML reference's `target` is its spec name and a typed relation's is its table name, so
  `catalog.vista(&reference.target)` resolves; it was the Rust type name.
- Typed and YAML column flags (`mandatory`, `hidden`, `searchable`, `indexed`, `label`,
  `request_param`) reach the vista column.
- `upsert` is one native statement on each dialect (`INSERT OR REPLACE`, `ON CONFLICT DO UPDATE`,
  `ON DUPLICATE KEY UPDATE`).
- PostgreSQL `watch` and MySQL `import` are refused by Vista without `Subscribe` and `Import`.
- MySQL native conditions are keyed by their rendered SQL; a condition of a foreign type is
  `IncorrectUsage`.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.8.0 — 2026-10-10

- MySQL Vistas: ordering, quicksearch, page size, `fetch_page`, `fetch_window` and `fetch_next`
  (stable tiebreak on the id column).
- MySQL: transactional `import_vista_values` (`can_import`); ids match under the column collation;
  statements are chunked under the 65,535-placeholder limit; set checks are batched.
- MySQL: Rhai-scripted references (`mysql: { rhai: … }` on a reference), `with_condition`,
  `add_raw_condition` and `mysql.modify:`.
- **Breaking:** `MysqlVistaSpec`'s reference extras type is now `MysqlReferenceExtras`.
- MariaDB 11 is supported and tested in CI.
- MySQL JSON extraction renders `JSON_UNQUOTE(JSON_EXTRACT(…))` / `JSON_EXTRACT(…)` instead of
  `->>` / `->`.
- MariaDB rejects `DateTime<FixedOffset>` binds (documented).
- `base:`-derived specs keep their own `references:` (SQLite, PostgreSQL, MySQL).
- Requires vantage-table 1.3.0.

## 0.7.1 — 2026-10-07

- Fixed: on PostgreSQL an operator condition on a column the written record omits (`price > 10`) is a
  `Conflict`, not a type error; the set probe types an absent column's NULL from the column.

## 0.7.0 — 2026-10-05

- Removed the uncompiled `rhai_engine/dialect_functions.rs` (`strftime`, a second `group_concat`);
  use `date_format()` and the registered `group_concat()`.
- **Breaking:** by-id writes follow the write contract on SQLite, PostgreSQL and MySQL: delete of a
  missing row or one outside the table's conditions is `Ok` (undoes the 0.6.26 NotFound); insert of
  an existing id in the set returns the stored row; an id held outside the set is `Conflict`.
- Patch, replace and delete are confined to the table's conditions in the statement; a written row
  must still satisfy them (checked by a one-row probe), else `Conflict`.
- Fixed: a patch or insert outside the set ran and only then reported "not found" / "Inserted row
  disappeared".
- `condition_equality`: `column = value` conditions fill on insert.
- Vista shells advertise `can_confine_writes`.

## 0.6.28 — 2026-10-04

- Builds without the `vista` feature again (the vista `Like` pattern helper is gated on it).

## 0.6.27 — 2026-10-04

- SQLite, Postgres and MySQL share one statement path (deferred parameters, placeholders,
  binding, `execute_affected`) and one patch re-read.
- Postgres and MySQL query errors carry the SQL, as SQLite's do.
- Postgres and MySQL share one `defer`, and `aggregate` uses the same first-cell rule.
- MySQL insert-return-id errors carry the SQL.
- SQLite-only builds compile without dead-code warnings.
- The vista factories use the spec helpers of `vantage-table` 1.1.1.
- Depends on `vantage-expressions` 1.0.1, `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.26 — 2026-10-03

- Deleting a missing row fails with `ErrorKind::NotFound` on SQLite, Postgres and MySQL.
- `execute_affected` on `SqliteDB`, `PostgresDB` and `MysqlDB` returns the affected-row count;
  its errors keep the sqlx error as their source.
- Spec `lazy:` columns become Vista computed columns, on Postgres and MySQL too.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.25 — 2026-10-03

- A patch that finds no row fails with `ErrorKind::NotFound` on SQLite, Postgres and MySQL.
- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0, `vantage-rhai` 1.0.0.

## 0.6.24 — 2026-09-19

- `PostgresDB::connect` and `MysqlDB::connect` fail immediately on a refused
  or unreachable server instead of retrying for the pool's 30-second acquire
  deadline: one probe connection, then a lazily built pool.

## 0.6.23 — 2026-09-08

- `add_op_condition` handles `FilterOp::Like`: `LIKE '%…%' ESCAPE '$'` on
  SQLite and MySQL, `ILIKE` on Postgres — matching what quicksearch already
  does on each dialect.
- The `%…%` escape lives in one place (`like_pattern_str`), shared by
  quicksearch and by the new operator, so the two cannot drift.

## 0.6.22 — 2026-09-05

- The `rhai` feature runs on a `vantage-rhai` host: `register_engine!` emits
  a `SqlVocab` for the dialect plus one lazily built, bounded host
  (`__host()`), and `__create_engine` is gone. Query-source scripts compile
  through the host's cache — a table's script parses once, not per build.
- `eval_to_select_args` binds `args` and `base` through an `Env`;
  `eval_to_select` delegates to it. The `rhai` crate is reached as
  `vantage_sql::rhai_engine::rhai` (re-exported from `vantage-rhai`), so a
  consumer no longer needs its own `rhai` dependency to match versions.
- An unknown identifier in a script now reads "unknown name `x`" (the host's
  message) rather than rhai's variable-not-found text.

## 0.6.21 — 2026-08-25

- **Observation args for `rhai:` vistas.** A query-sourced table's script can
  now read values supplied at open time through an `args` map
  (`if "lob" in args { … }`), so a caller filters *before* aggregation instead
  of wrapping a finished aggregate in an outer `WHERE`. Values the script
  embeds bind as query parameters like any other scalar. The script can also
  route between source tables on argument presence.
- **PostgreSQL vista parity with SQLite.** `PostgresTableShell` gained
  `clone_shell`, `add_search`, `clear_search`, `set_page_size`, `fetch_page`
  and `fetch_next`, and now advertises `can_search`, `can_set_page_size`,
  `can_fetch_page` and `can_fetch_next`. Postgres tables previously
  under-advertised, so consumers fell back to the slowest honest path: no
  server-side quicksearch, and no declared page size. Postgres quicksearch
  also matches case-insensitively (`ILIKE`), as SQLite's `LIKE` already did.
- **Identifiers escape embedded quotes.** `Identifier` renders `a"b` as
  `"a""b"` rather than interpolating it raw. Identifiers were code-defined by
  construction until observation args made them reachable from runtime values
  (`ident(args.col)`).
- `from_as(<select>, alias)` in the Rhai vocabulary — derived tables, for
  rank-then-regroup and top-N-plus-Other shapes.
- **Paged Postgres reads are a stable window.** `fetch_page`, `fetch_next` and
  `fetch_window` order by the id column when the caller has set no order of
  its own. `LIMIT`/`OFFSET` without `ORDER BY` lets PostgreSQL return rows in
  any order — a parallel or bitmap scan readily does — so successive pages
  could repeat one row and skip another with nothing to signal it.
- **Bug fix (data loss):** a Postgres cursor scan ended early on a table whose
  id column is not unique. Rows are keyed by id, so duplicates collapse and a
  full SQL page can arrive under-length; the scan read that as the end of the
  set and dropped every remaining page. Exhaustion is now an EMPTY page, at
  the cost of one extra round trip per scan. The source also warns when the
  collapse happens, since it silently shrinks any read.

## 0.6.20 — 2026-08-22

- **Bug fix (data loss):** `delete_all` on a conditioned table deleted the whole
  table. The SQLite, Postgres and MySQL sources built `DELETE FROM <table>` from
  the table name alone and never read the table's conditions, so a caller that
  narrowed a table and then deleted it lost every row. The conditions are now
  applied, and an unconditioned table still truncates as before.

## 0.6.19 — 2026-08-16

- The SQLite, Postgres and MySQL shells implement `preview_query`, returning the
  SELECT as it stands with values rendered inline. The executed form binds those
  same values as parameters.

## 0.6.18 — 2026-08-12

- **Bug fix:** the Postgres, MySQL and SQLite shells resolve relations whose
  target constructor returns a typed table. `get_ref_target` went through an
  entity-typed downcast that failed, so a reference field's list of eligible
  rows came back as an error.

## 0.6.17 — 2026-08-07

- **Bug fix:** a search keeps the conditions of the table. The search
  looks in each column, and `AND` binds more tightly than `OR`. Thus
  `role = 'admin' AND <first branch> OR <second branch>` let each row
  that matched a later branch ignore the role condition. The branches
  are now one group with brackets.
- `or_` and `and_` are also methods on the operation trait:
  `price.gt(100).or_(featured.eq(true))`. The functions stay available.
- **Behaviour change:** `or_` and `and_` give a `ConditionGroup`, which
  writes one set of brackets around the chain and no brackets around
  each operand. `or_(a, b)` gave `(a) OR (b)`, and it now gives
  `(a OR b)`. A chain stays flat: `a.or_(b).or_(c)` gives
  `(a OR b OR c)`, not a nest. To make a different group, nest the
  calls: `a.or_(b.or_(c))`.

## 0.6.16 — 2026-07-26

- **Behaviour change:** a Postgres vista no longer advertises `can_subscribe`
  just because it is writable. `LISTEN` on a channel no trigger ever feeds
  succeeds and then blocks forever, so the old flag promised a feed that may
  never arrive — indistinguishable, to a consumer, from a table where nothing
  happens. Watchability is now opt-in via
  `PostgresVistaFactory::with_notify(true)`, by which the application declares it
  installed the `{table}_changed` trigger. Postgres cannot be asked whether that
  trigger exists, so the application is the only party that can answer honestly.
  Callers relying on the implicit flag add one builder call; nothing else changes.
- Reference traversal carries that declaration across. `get_ref`,
  `get_ref_target` and contained-reference traversal each build a fresh factory
  internally, so without this a relation target came back unwatchable even on a
  database whose tables all have triggers.

## 0.6.15 — 2026-07-23

- `add_op_condition` pushes non-equality filters into the SQL query for all three
  flavours (SQLite/Postgres/MySQL): `!=`, `<`, `<=`, `>`, `>=`, and `in` /
  `not in` (via `in_list` / `not_in_list` over a `Value::Array` operand). The
  factories advertise `can_filter_operators`.

## 0.6.14 — 2026-07-23

- SQLite binds lower `Tag(8)` record references (`["table", id]` or
  `"table:id"`) to their id — a numeric id binds as INTEGER, so
  reference values from dropdowns insert cleanly into integer FK
  columns instead of panicking `bind_by_cbor: unexpected CBOR value`.
- Binding a value SQLite can't express is now a typed error naming the
  parameter position and value shape — never a panic (these values come
  straight from user forms).
- Failed SQLite queries carry context: the SQL (truncated at 500 chars)
  and a parameter-type summary (`?1=Text ?2=Integer …`, types only) —
  enough to see which table/column a `datatype mismatch` points at.

## 0.6.13 — 2026-07-22

- Vista factories (SQLite/Postgres/MySQL) lower **dotted spec columns**
  (`author.name`) as implicit-reference imports through
  `with_active_columns`, after the spec's references are registered. A
  dotted column previously went through the plain `add_column` path,
  selecting a nonexistent identifier and reading empty. Declared-column
  YAML now matches the typed API: dotted names traverse the has-one
  chain and project as read-only correlated imports.

## 0.6.12 — 2026-07-21

- Implicit-references review fixes: vista factories flag computed columns
  (implicit-reference imports, expression, lazy) `calculated` in metadata.
  Quicksearch skips imported columns — the dotted identifier is not a real
  field in a WHERE clause (SQLite would degrade it to a string literal and
  match wrong rows; Postgres/MySQL would error at fetch time).

## 0.6.11 — 2026-07-21

- SQLite / Postgres / MySQL advertise `TableSource::supports_traversal`, so
  implicit references (`Table::with_active_columns`) lower into nested
  correlated scalar subqueries on their existing `related_correlated_condition`
  — no native-path override needed. The vista factories advertise
  `can_traverse_in_columns`.

## 0.6.10 — 2026-07-16

- CBOR↔JSON bridge is the shared `vantage-types` walker under a local `SqlDialect`;
  behavior unchanged (NaN/Infinity as strings, UTF-8-else-hex bytes, `Tag(10)` decimals
  as numbers). The `From<JsonValue>` conversions in all three drivers no longer carry an
  `.expect()` panic path.

## 0.6.9 — 2026-07-16

- Postgres live subscriptions. The Postgres Vista advertises `can_subscribe` and
  implements `watch_vista` via `PgListener`, streaming a coarse
  `VistaChange::Invalidated` on every `LISTEN/NOTIFY` on the `{table}_changed`
  channel (which the application feeds from a trigger). This lets `dio.watch()`
  drive a Postgres-backed reactive view with no hand-written listener — the same
  call the SurrealDB path uses.

## 0.6.8 — 2026-07-15

- SQLite vista factory honours the column spec's `lazy: <rhai script>` form —
  the script sees the record built so far as `row`, chaining in declaration
  order (requires the `rhai` feature, which now also enables
  `vantage-vista/rhai`).

## 0.6.7 — 2026-07-02

- SQLite's shell is now `Clone` and implements `TableShell::clone_shell`, so a
  consumer (e.g. a diorama paged scenery) can build a per-view ordered copy —
  `clone_shell()` → `add_order` → `fetch_window` — to page rows in server order.
  The clone is cheap: it copies the wrapped table's query state (the same clone
  `fetch_window` already does per call) while the connection pool stays shared.

## 0.6.6 — 2026-06-28

- TLS support for the Postgres and MySQL connection pools: sqlx is now built with the `tls-rustls`
  feature (rustls + ring + webpki), so a `DATABASE_URL` with `sslmode=require` negotiates an
  encrypted connection. This is required against servers that enforce SSL — e.g. Amazon RDS for
  PostgreSQL 15+, whose default parameter group sets `rds.force_ssl = 1` and rejects unencrypted
  sessions. No API change; existing non-SSL connections keep working (sqlx defaults to
  `sslmode=prefer`).

## 0.6.5 — 2026-06-28

- The Postgres table source honors `Table::with_text_id()` (vantage-table 0.6.9): a text-keyed
  table binds its id as text on every by-id insert/get/replace/patch/delete, instead of coercing an
  all-digit id to `bigint`. Tables without the flag keep the integer-coercing default.
- The Postgres Vista shell implements `fetch_window(offset, limit)` (and advertises
  `can_fetch_window`), so windowed pagination works through the Vista facade, matching the SQLite
  shell.

## 0.6.4 — 2026-06-26

- A NULL id read back from a row is no longer coerced to the literal string `"Null"`: rows with a
  NULL id are skipped on read, and an insert whose `RETURNING` id comes back NULL (a `PRIMARY KEY`
  with no `DEFAULT`/sequence and no supplied id) fails with an explanatory error instead of a bogus
  id. Pair such tables with `Table::with_generated_id` to mint the id client-side. Applies to the
  SQLite, Postgres, and MySQL table sources.
- On the explicit-id insert/replace paths the id the caller passes is now applied after the record,
  so it stays authoritative even when a `before_insert` hook (e.g. an id generator) also wrote an id
  into the record.

## 0.6.3 — 2026-06-25

- `AnySqliteType` implements `InvariantValue` (via the type-system macro's `null_when:
  ciborium::Value::Null`), so SQLite participates in vantage-table's backend-agnostic set-invariant
  enforcement (see 0.6.6): a row written into an equality-scoped set, such as a traversed has-many
  relation, carries its foreign key automatically.

## 0.6.2

### Added

- `SqliteOperation`, `PostgresOperation` and `MysqlOperation` gained `not_in` and `not_in_list`,
  mirroring the existing `in_` / `in_list` pair.

## 0.6.1

- SQLite Vista now implements `fetch_window` (advertised via `can_fetch_window`), serving an
  arbitrary `[offset, offset + limit)` row window through `Pagination::window`. Previously only
  page-indexed `fetch_page` was available, so random-access window fetches were refused.
- Regression test `vista_get_ref_preserves_with_expression_columns` covers `vantage-table` 0.6.4's
  fix for computed columns surviving `get_ref` entity erasure — a typed child with a
  `with_expression` now keeps that column when reached through a parent vista's `get_ref`.

## 0.6.2 — 2026-06-21

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.9 — 2026-06-07

### Changed

- `register_engine!` is split so its registrations live in a reusable
  `__register_engine_onto(&mut Engine)`; the macro and `__create_engine` call it. Prepares the SQL
  backend for the conventional Rhai-scripted reference traversal added in `vantage-vista` 0.5.4. No
  behavior change for existing engine call sites.

## 0.5.8 — 2026-06-06

### Changed

- Tracks the `vantage-vista` thin refactor (0.5.3): dropped the obsolete `with_foreign` vista
  integration test now that cross-persistence traversal lives in `vantage-vista-factory`. No
  functional change to the SQL backends.

## 0.5.7 — 2026-06-02

### Added

- Tables can be sourced from a sub-`SELECT` via `vantage-table`'s new `SelectSource`
  (`type Source = SelectSource<SqliteSelect>`), rendering `FROM (<select>) AS <alias>`.
- SQLite vista specs accept a `sqlite.rhai:` block: a Rhai script that builds the vista's source
  `SELECT` instead of pointing at a physical table. The resulting vista is read-only
  (insert/update/delete capabilities are cleared). Requires the `rhai` feature.

## 0.5.6 — 2026-06-01

### New Features

- **Rhai DSL Engine**: Write SQL queries in Rhai scripting language with full cross-database
  support. The new `rhai` feature flag enables a high-level DSL that compiles to vendor-specific SQL
  for SQLite, PostgreSQL, and MySQL. Example:

  ```rust
  let users = table("users").alias("u");
  select()
      .from(users)
      .expression(users["name"])
      .where(users["age"] >= 18)
      .order_by(users["name"], "asc")
  ```

  - Automatic identifier quoting (backticks for MySQL, double quotes for PostgreSQL/SQLite)
  - Dialect-aware primitives: `date_format()` translates to `strftime()`/`TO_CHAR()`/`DATE_FORMAT()`
  - New `group_concat()` primitive with DISTINCT support (maps to `GROUP_CONCAT`/`STRING_AGG`)
  - Comparison operators (`==`, `!=`, `<`, `>`, `<=`, `>=`) work across all backends
  - Test runner with `--fix` mode for generating SQL snapshots

- **GroupConcat Primitive**: Cross-database string aggregation with optional DISTINCT. Renders as:
  - SQLite/MySQL: `GROUP_CONCAT(DISTINCT expr, ',')`
  - PostgreSQL: `STRING_AGG(DISTINCT expr, ',')`

### Internal Changes

- Added `SelectBuilder` and `JoinBuilder` traits for database-specific select/join operations
- Refactored select builder methods into dedicated module (`src/rhai_engine/select_methods.rs`)
- Implemented comparison operators module (`src/rhai_engine/operators.rs`)
- New test infrastructure: `examples/rhai_test.rs` runner with snapshot testing support
- Added `tests/rhai-tests/` directory with `.rhai` query files and `.sql`/`.err` snapshots for all
  three backends

## 0.5.5 — 2026-05-31

- Contained relations on SQLite, PostgreSQL, and MySQL: embedded collections stored as JSON columns
  surface as editable sub-Vistas, with eager writeback patching the host column. Postgres and MySQL
  share the SQLite path verbatim. Also lowers a YAML `contained:` section in `table_from_spec`. See
  the
  [contained relations guide](https://romaninsh.github.io/vantage/new-persistence/step9-contained-relations.html).

## 0.5.4 — 2026-05-30

- The SQLite, PostgreSQL, and MySQL shells implement
  [`TableShell::get_ref_target`](https://docs.rs/vantage-vista/0.5.1/vantage_vista/trait.TableShell.html),
  and their factories populate `VistaMetadata::references` — enabling
  [vantage-vista 0.5.1](https://docs.rs/vantage-vista/0.5.1/vantage_vista/)'s nested insert through
  relations. Tracks [vantage-table 0.5.4](https://docs.rs/vantage-table/0.5.4/vantage_table/).

## 0.5.3 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.2 — 2026-05-23

- Drops the `vantage_table::any::AnyTable` re-export from `prelude` — `AnyTable` is deleted upstream
  in [vantage-table 0.5.2](https://docs.rs/vantage-table/0.5.2/vantage_table/). Use the driver's
  `vista_factory().from_table(...)` for cross-driver wrapping.

## 0.5.1 — 2026-05-23

- Tracks [vantage-dataset 0.5.0](https://docs.rs/vantage-dataset/0.5/vantage_dataset/)'s `ImTable` /
  `ImDataSource` parametrization. No public API change in this crate.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.9 — 2026-05-18

- Tracks [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/)'s
  schema-on-source refactor. Each SQL `*TableShell` now owns its
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html)
  and implements the new `columns` / `references` / `id_column` shell methods. Factory entry points
  (`db.vista_factory().from_table(...)` / `from_yaml(...)`) are unchanged.
- Pins `vantage-vista = "0.4.10"`.

## 0.4.8 — 2026-05-17

- All three SQL `*TableShell`s ship the full Stage 5 query surface:
  [`add_order`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_order)
  on any column (every column gets the
  [`ORDERABLE`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/flags/constant.ORDERABLE.html)
  flag at factory time),
  [`add_search`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_search)
  via the existing `search_table_condition`, and offset-style pagination
  ([`set_page_size`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.set_page_size) +
  [`fetch_page`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_page)
  /
  [`fetch_next`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.fetch_next),
  encoding the cursor as a 1-based page number).
- Capabilities updated: `can_order`, `can_search`, `can_set_page_size`, `can_fetch_page`,
  `can_fetch_next` all `true`. The retired `paginate_kind` flag is gone — drop it from any direct
  `VistaCapabilities` construction.
- Pins `vantage-vista = "0.4.9"`, `vantage-table = "0.4.12"`.

## 0.4.7 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.6 — 2026-05-16

- All three SQL `*TableShell`s implement
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref)
  and `get_ref_kinds`: row-based reference traversal at the Vista layer. Each shell converts the
  CBOR parent row into the driver's `Any*Type` map, calls `Reference::resolve_from_row` on the
  wrapped typed table, and re-wraps the result via the driver's own `VistaFactory`.
- `eq_value_condition` implemented on `SqliteDB`, `PostgresDB`, `MysqlDB` via their respective
  `*Operation::eq` traits, returning the driver's native condition type.
- Integration tests in `tests/sqlite/6_vista.rs` exercise the new path end-to-end against in-memory
  SQLite: same-driver `has_many` traversal, `Vista::list_references` cardinality, and the
  `Vista::with_foreign` lazy-closure invariant.
- Pins `vantage-vista = "0.4.7"`, `vantage-table = "0.4.10"`.

## 0.4.5 — 2026-05-09

- Pins `vantage-types` to `>= 0.4.2`. The `RichText`-returning `TerminalRender` impls landed in
  0.4.4 alongside `vantage-types 0.4.2`; without an explicit floor, cargo could resolve
  `vantage-types` to 0.4.0/0.4.1 and fail to compile against the old trait shape.

## 0.4.4 — 2026-05-04

- New optional `vista` feature wires SQLite, Postgres, and MySQL into
  [`vantage-vista`](https://docs.rs/vantage-vista). Call `db.vista_factory().from_table(table)` to
  expose any typed `Table<…>` as a `Vista`, or load a YAML spec via `build_from_spec` for
  config-driven setups.
- Each backend ships its own `*VistaSpec` / `*VistaFactory` / `*TableShell` triple under
  `mysql::vista`, `postgres::vista`, and `sqlite::vista`, with full read/write/count capabilities
  and `eq` filtering through the existing typed-column path.
- Backend-specific `sqlite:` / `postgres:` / `mysql:` blocks in the YAML spec let you override table
  and column names without leaving the spec.
- `from_table` now preserves the original entity type instead of erasing to `EmptyEntity` —
  `Table<Db, E>` survives the wrap so user-defined `with_expression` closures parameterised over `E`
  still typecheck. The boxed `TableShell` in `Vista` keeps the dyn-erasure boundary at one place.
- `*TableShell` implements
  [`driver_name`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/trait.TableShell.html#method.driver_name)
  so
  [`Vista::driver()`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/struct.Vista.html#method.driver)
  reports `"sqlite"` / `"postgres"` / `"mysql"` for diagnostics.
- Bumps minimum [`vantage-vista`](https://docs.rs/vantage-vista/0.4.4/) requirement to 0.4.4.

## 0.4.3 — 2026-04-19

- SQL `is_null` / `is_not_null` operations rendered as `{} IS NULL` / `{} IS NOT NULL` for sqlite,
  postgres, mysql.
- Doc fixes in `docs4`.
