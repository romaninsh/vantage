# Changelog

## 5.3.0 — 2026-12-26

- **Breaking:** a duration is refused in a write, an import and a condition, with the column's name, because MongoDB has no type for one. Before, whatever was inside the value was stored: a map or a list of numbers, or text. Declare the column `int` and store its seconds: `took.seconds` in a script.
- A table with a `type: duration` column doesn't load. The error says that MongoDB has no duration type.
- `cbor_to_bson` turns a duration into `{ "$duration": "PT2H45M" }`, which the writes above refuse. A document of your own with a `$duration` key is stored as before, unless it holds exactly such text.

## 5.2.1 — 2026-12-17

- An import gives its before-insert hooks each row's id (vantage-table 6.2.0).

## 5.2.0 — 2026-12-17

- A dotted column through a relation with several keys, or with a key on a target field other than the id, is refused naming the relation: a `$lookup` matches one field against the target's id. The join builder refuses such a hop as well, instead of joining by the first key. Requires vantage-table 6.1.0.

## 5.1.0 — 2026-12-12

- `type: binary` columns: stored as BSON binary (generic subtype), and writable collections advertise `Capability::Binary` (a pipeline view doesn't). Only CBOR bytes are written; `""` and null store null, and text is refused with "`content`: expected bytes". Other binary subtypes (UUID, MD5) read and write as before.
- A list, a window and a keyset page leave binary columns out of the query (`{ "content": 0 }` in the projection); a get of one row reads them. A joined binary column (`client.avatar`) is still read, through its join. A change event comes without them (the change stream still sends the bytes; the vista drops them). The preview shows the projection a list really sends.
- A table's inactive stored columns are now left out of its lists (`with_active_columns`), as on SQL; before, active columns had no effect on MongoDB reads. A get of one row, the check a patch makes against the table's filter, and `column_values_expr` still read rows whole, and a sort key stays in the projection so a keyset page finds the next one. Tables the vista factory builds keep every column active.
- Vistas take `FilterOp::Is` and `FilterOp::IsNot` (`{ f: value }` and `{ f: { $ne: value } }`, which MongoDB already compares NULL-safely: a missing field is null). Before, both were refused as unsupported, so the file route's write-once check (`content is null`) failed on MongoDB.

## 5.0.1 — 2026-11-27

- A `nested_path` column saved as null removes its field from the host document (vantage-table 6.0.0); before, the document kept `de_DE: null`. Writes stay read-merge-write.
- A projection that lists a field and a path under it (`name` and a nested column at `name.en_US`) keeps only the parent, in `find` and in the pipeline's `$project`. MongoDB 4.4+ refused the pair with "Path collision at name.en_US"; the nested column reads its key from the projected parent.
- A `nested_path` root written whole keeps fields no nested column reads (vantage-table 6.0.0): `address = {secret: …}` is no longer refused. A dotted key (`address.street`) still names a declared field.
- `build_from_spec_in(spec, cx)`: `lazy:` columns compile on the context's script host, on the root table and its reference targets. Requires vantage-table 6.0.0.
- A spec column's own `nested_path` (vantage-vista 3.2.0) works as `mongo: { nested_path }` does; set both and they must agree. The `contains_one` relations the paths make come from `VistaSpec::contained_relations`, which also checks them; deeper paths (`address.geo.lat`) still nest, and the relations stay unlisted.
- A `nested_path` root may also be a column of its own, read whole. It used to be refused ("a nested_path root is also a column or a contained relation of the table"); a root that is a contained relation, or a column stored under another field (`mongo: { field: shipping }`), still is.

## 5.0.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<AnyMongoType>` and the vista shell's
  `insert` returns `(String, Inserted<CborValue>)`. Use `.into_record()` for the row.
- An insert reports `Created`, or `Existed` with the stored document when the id is already in
  the set.
- Driver errors are `Unavailable` when the server couldn't be reached: IO failures, no server
  selected in time, a cleared connection pool. Server refusals (write errors, validators,
  duplicate keys) are not, and neither is a failed commit, which may still have applied.
- Requires vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0, vantage-vista 3.0.0.

## 4.2.0 — 2026-11-21

- YAML column type `json`: a sub-document or an array as one value, unchecked inside. It takes JSON
  text too, refuses a scalar, and over a stored value keeps the stored types of the parts a write
  repeats.
- `nested_path` columns are sugar for contained relations: the columns under one root
  (`address.city`, `address.zip`) form an unlisted `contains_one` whose table declares `city` and
  `zip`, nested again for a deeper path (`place.geo.lat`). The vista writes each column as its
  dotted key, and the table merges it into the stored sub-document, so fields stored beside it
  stay on insert, replace and patch alike. A sub-document written whole takes only the declared
  paths; `address: null` clears it. A typed table wrapped with `from_table` gets the same sugar for
  each column with a dotted alias (`with_alias("address.city")`).
- Removed the driver's own check of keys inside a nested root (`refuse_undeclared_nested`): the
  contained table now does it for every write, and on import.
- Contained relations: `contained_records` / `contained_host` map a host column's sub-document or
  array of sub-documents to records and back; a host given as JSON text is parsed first. A refusal
  names the value's BSON type, not the value.
- Requires vantage-table 4.2.0.

## 4.1.0 — 2026-11-20

- Dates, times and instants in the carrier forms of `vantage_types::temporal`: a `date` reads
  as `Tag(1004)` (was `Tag(100)`), a `timestamp` as `Tag(0, "…T16:01:00.123000Z")` (six digits,
  millisecond precision), and a `time` column is typed: stored as `"16:01:00.000000"`, read as
  `Tag(101)`. Writes take any accepted form, `Tag(1004)` included (it was refused).
- Strings another program left in those columns read typed. A stored value that isn't its
  column's kind fails the read, naming the column, including a DateTime with a time of day in a
  `date` column (it used to read as its UTC date).
- Tests: MongoDB runs `contract::check_temporal`.

## 4.0.2 — 2026-11-19

- Tests: run `contract::check_list_condition`.

## 4.0.1 — 2026-11-19

- A sub-document written under the top of a nested column path holds only declared paths:
  with `city` stored at `address.city`, a write of `{"address": {"secret": 1}}` fails with
  Forbidden "column is not declared on this table" instead of storing `address.secret`. A scalar,
  array or null under `address`, which would replace the whole sub-document, is refused too, and
  a vista import runs the same check.

## 4.0.0 — 2026-11-16

Requires vantage-table 4.0.0, whose `TableSource` the prelude re-exports.

- A table narrowed by a related table (as an inherited access rule does) reads the parent with
  the session of the handle evaluating the condition, so inside a transaction it sees the
  transaction's rows. `MongoCondition::DeferredIn` holds a `RelatedRead` that takes the
  `MongoDB`; `MongoCondition::resolve`, `resolve_conditions`, `MongoSelect::build_filter` and the
  `as_read_pipeline`, `as_count_pipeline` and `as_aggregate_pipeline` builders take the `MongoDB`.
  A negated deferred condition is `MongoCondition::Not`.
- Roll-ups are refused when the query is built or read, and by `check_expressions` at load.
- Columns declared `date` and `timestamp` store BSON datetimes (`date` at midnight UTC) and read
  as `Tag(100, "YYYY-MM-DD")` and `Tag(0, "…Z")`. They take the same text as SQLite (date only,
  space or `T`, minute precision, fraction, `Z` or an offset; naive text is UTC). Text stored by
  older versions still reads typed; text that is no date fails the read with the column named.
  Conditions on them take their value through the same coercion, and `comparable_condition`
  gives it too.

## 3.3.0 — 2026-11-14

- A MongoDB Vista takes `add_order` (a later key of the sort document): later columns break the
  ties of the first, so a Rhai `.sort("a").sort("b")` sorts by both. Requires vantage-vista
  2.11.0.

## 3.2.1 — 2026-11-13

Requires vantage-table 3.8.0.

- Fix (VAN-442): negating an `And`, a multi-key document or a deferred condition gave
  `(NOT a) AND (NOT b)`, an unnegated deferred condition, or invalid `$not` placement. It now
  negates the whole condition, using `$nor` where `$not` does not apply.
- Fix (VAN-389): a YAML spec id column flagged `auto` marks the Vista id `Auto`, so a scripted
  insert can leave the id out. MongoDB generates only `_id`, so an `auto` id column stored at
  any other path is a build error naming the column.
- Negating a condition whose value is a regular expression gives `{ field: { $not: /re/ } }`;
  it was `$not: { $eq: /re/ }`, which compares the regex object and so matched every row.
- The `stream_pool_size_caps_concurrent_streams` test runs in about 1.3 s instead of 8 s, inside
  the 5 s test limit (NEXTEST-5S).

## 3.2.0 — 2026-11-11

- A write the server refuses with `DocumentValidationFailure` (code 121) now reads as the broken
  rules, for example `min_level: maximum 60; name: required`, instead of "MongoDB insert_one
  failed". The error is `ErrorKind::InvalidValue` (422); the server's full details stay in the
  context. It walks `$jsonSchema` and query-operator validators, including nested properties
  (`a.b`) and array items. Covers insert, replace and patch; `import` is unchanged.
- A patch on a `nested_path` column writes that leaf alone (`$set: {"address.city": …}`), so the
  other fields of the sub-document, declared or not, stay as stored. Before, a patch wrote the
  whole sub-document and dropped its siblings. When a parent on the path is absent, `null` or not
  a document, which a dotted `$set` can't pass through, the patch sets that parent to a new
  sub-document built from the leaves it writes.
- The vista factory accepts the full YAML type vocabulary: `time` is text, `bytes` an integer
  byte count; `date` and `timestamp` were already `DateTime`.
- Requires vantage-core 1.3.0.

## 3.1.1 — 2026-11-07

Requires vantage-table 3.5.0.

- The vista's upsert goes through `Table::upsert_value`: an insert of a missing row, a replace of
  a stored one, each with its own hooks.
- `Table::with_rollup` fails with `Unsupported`: "rollup columns aren't supported on MongoDB yet".
  `get_subquery_as` / `get_subquery_erased` fail with `Unsupported` instead of panicking.
- `MongoSelect::as_avg` previews `$avg`. Requires vantage-expressions 1.3.0.

## 3.1.0 — 2026-10-31

Requires vantage-vista 2.6.0 and vantage-table 3.2.0.

- MongoDB takes part in a `Transaction` on a replica set, through the shared `TxSlot`. A
  standalone server has no transactions and refuses with `"<table>" can't take part in a
  transaction`.

## 3.0.2 — 2026-10-26

- Tests of one behaviour are folded into one test each (search, deletes, selects, references,
  joined columns, paging, declared types, import, change streams, the rhai `oid`/`date` helpers)
  and tests another test already covers are dropped: 326 tests become 301 with the same coverage.
  No API or behaviour change.

## 3.0.1 — 2026-10-25

- A test whose assertions another test already makes is dropped. No API or behaviour change.

## 3.0.0 — 2026-10-18

Requires vantage-table 3.0.0 and vantage-vista 2.1.0.

### Breaking changes

- `MongoCondition::DeferredIn { column, deferred }`: what `related_in_condition` now returns, so
  the condition names its column. It resolves like `Deferred`. Upgrade: an exhaustive `match` on
  `MongoCondition` needs the new arm.

### Other changes

- `MongoVistaFactory::with_injector(TableInjector<MongoDB>)`. The injector runs on the root
  table, each reference target (plain or scripted), and `table()` inside `modify:` scripts.
- `in_values_condition` builds `{ field: { $in: [..] } }`, with each id-like value in both
  spellings as `eq_value_condition` does. `describe_condition` and `condition_column` are
  implemented.
- The shell's `count` and `watch` run the table's `BeforeSelect` hooks first. Replace and patch
  read the stored row through the table, so a refusing `BeforeSelect` refuses them too.
- Writable collection vistas advertise `writes_reach_hooks`; pipeline views don't.
- `vista::register_rule_conditions(engine)` (`rhai` feature): the `mongo::` vocabulary and
  `table.with_condition(<map or mongo::doc()>)` for rule scripts, which narrows the table by
  the filter document as a `modify:` script's `with_condition` narrows a vista.

## 2.0.1 — 2026-10-15

- The in-crate unit tests move to the blackbox suite under `tests/`, duplicate tests are dropped,
  and public behaviour the docs promise but nothing tested gets a test. No API or behaviour change.
- Doc fixes: the `operation` example uses `eq_bool(false)`, the real method, and `MongoRefBlock::rhai`
  says a build without the `rhai` feature fails rather than ignoring the script.

## 2.0.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0: `fetch_page` and `set_page_size` are gone, and
  `fetch_next` is `fetch_cursor(token, limit)`, a keyset cursor advertised on every vista. A
  `limit` of 0 is an error, and a token that doesn't match the current sort is refused.
- `MongoSpecResolver` is removed; `with_resolver` takes `Arc<dyn SpecResolver<MongoVistaSpec>>`.
  A closure passed there needs an annotated parameter (`|name: &str| ..`).
- `MongoVistaSpec` is `#[non_exhaustive]`; build it with `MongoVistaSpec::new(name)`.
- Raw conditions are native conditions: `add_native_condition` takes a `bson::Document` or a
  `MongoCondition`, keyed by its canonical extended JSON. Any other type is `IncorrectUsage`.
- A shell with declared columns refuses a condition or order on an unknown column. A column-less
  shell (a bare collection, a resolver miss) takes `Eq` on any top-level field.
- Join traversal is strict: the target must declare the join column (a has-many's foreign key).
- Pipeline and server views advertise no writes, no `Subscribe` and no `Import`; Vista refuses
  their writes before the shell.
- `preview()` is `{query, note}`: `query` is the `db.<coll>.find(..)` or `aggregate([..])` text,
  and `note` says when joins could not be resolved. The driver name is `vista.driver_name()`.
- A reference's `target` is its spec name (`table:`, not the `collection:` it reads) for a YAML
  reference and the collection name for a typed relation; it was the Rust type name.
- `get_ref` on an undeclared relation is "unknown relation (relation: x)", still `is_not_found()`.
- `get_ref(rel, None)` on a contained relation returns the bare target without write
  capabilities; it was `IncorrectUsage`.
- Rhai constructors are namespaced: `mongo::oid(..)`, `mongo::date(..)`, `mongo::doc([..])`.
  Their error texts and `to_debug` output name the qualified form.
- A script's `table(name)` that the spec resolver doesn't know is `is_not_found()`.
- A reference `rhai:` script without the `rhai` feature fails the build; it was ignored.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is. A spec-built
  vista with no flagged column searches every column (it matched nothing before).
- A spec reference with `keys:` narrows on every declared key, and the stored-field rule checks
  each key, column-level references included.

### Other changes

- References lowered through `ReferenceSpec::to_reference`; column-level `references:` reach the
  vista metadata as has-one references.
- A condition on `root.leaf` under a declared root is evaluated natively, with dot notation under
  the root's BSON path.
- A column-less spec reads documents as stored.
- `insert(None)` reads the stored row back through the set; `upsert` creates or replaces inside
  the set.
- Traversal is advertised on pipeline and server views, so scripted references reach a group
  view's rows.
- `watch` and `import` are refused by Vista without `Subscribe` and `Import`.
- A failed removal of the previous quicksearch condition propagates from `set_search`.
- YAML `searchable` reaches the vista column through `Column::from_spec`; the driver's own
  overlay is gone.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 1.1.1 — 2026-10-12

- Fix: `fetch_window` and `fetch_page` sort ties by `_id`, so consecutive windows no longer repeat or skip rows that tie on the sort.

## 1.1.0 — 2026-10-11

- Change streams use a dedicated client: `with_stream_pool_size` (default 100), app name
  `vantage-mongodb-streams`; `MongoDB::new()` handles share the given client.
- `mongo: { view: true }` declares a server-side view: read-only, not watched, not imported.
- `MongoDB::with_server_view` / `is_server_view`.
- Watch, write or import on an undeclared view (error 166) is unsupported and names `view: true`.
- Paged finds set `batch_size` to the limit.
- `MongoBlock` gains the pub field `view`; struct literals of `MongoBlock` need `..Default::default()`.

## 1.0.0 — 2026-10-10

- YAML `references:` are registered, with `with_resolver`; column-less fallback targets are keyed by `_id`.
- Nested paths survive traversal.
- Operator push-down: `can_filter_operators`, `can_traverse_to_set`.
- ObjectId and hex string match in filters and traversal.
- `fetch_window`.
- `get_some_value` honours sort.
- `as_field` no longer panics.
- **Breaking:** quicksearch covers only `SEARCHABLE` columns, by BSON path; a spec-built vista
  with none flagged matches nothing.
- Keyset `fetch_next`.
- Topology probe and `with_change_streams`; `MongoDB::connect` runs `hello` and, when the server
  is unreachable, waits out server selection before reporting `Unknown`.
- `Topology` is `#[non_exhaustive]`.
- **Breaking:** a reference whose key column is renamed (`field:`) or nested (`nested_path:`) is
  refused at build, unless it has a `mongo.rhai` script.
- Pipeline views refuse `$out` and `$merge`.
- `_id` copied from a read row is stored as an ObjectId.
- Change streams (`watch_vista`).
- `import_vista_values` is transactional.
- Raw conditions.
- Pipeline views: `mongo.pipeline`, `MongoView`.
- Dotted join columns via `$lookup`.
- Writes preserve types; new `datetime` and `decimal` column types.
- **Breaking:** typed ObjectId, DateTime and Decimal128 columns reject unparseable text.
- Rhai: `rhai` feature, `with_condition`, `oid()`, `date()`, `doc()`, `mongo.rhai`, `mongo.modify`,
  scripted references.
- Replica-set dev scripts and CI.
- Depends on `vantage-table` 1.3.0.

## 0.7.0 — 2026-10-05

- **Breaking:** by-id reads and writes honour the table's filter: `get_value` of a document outside
  it is `None`; insert/replace/patch/delete are confined; an id held outside the set is `Conflict`.
- Insert of an existing id in the set returns the stored document (was a duplicate-key error);
  patch of a missing document is `NotFound`.
- A written document must match the filter (`$documents` probe), else `Conflict`.
- `condition_equality`: `{field: value}` / `{field: {$eq: value}}` fill on insert.
- Vista shells advertise `can_confine_writes`.

## 0.6.9 — 2026-10-04

- The vista factory uses the shared spec helpers.
- Depends on `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.8 — 2026-10-03

- Spec `lazy:` columns become Vista computed columns.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.7 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0.

## 0.6.6 — 2026-08-16

- `MongoTableShell` implements `preview_query`, returning the collection and the
  rendered find.

## 0.6.5 — 2026-08-12

- **Bug fix:** `MongoTableShell::get_ref_target` resolves relations whose target
  constructor returns a typed table. It went through an entity-typed downcast
  that failed, so a reference field's list of eligible rows came back as an
  error.

## 0.6.4 — 2026-07-23

- Doc-comment fix: escape generics so `rustdoc -D warnings` passes. No
  code change.

## 0.6.3 — 2026-07-21

- Docs: fixed rustdoc doc-comment links (`Vec<AnyMongoType>`, `MongoId::from_str`)
  so the workspace docs book builds clean under `-D warnings`.

## 0.6.2 — 2026-07-16

- `AnyMongoType`'s CBOR bridge uses the same structural bson↔cbor converters as the
  Vista source (now un-gated in `types::cbor`; the `vista::cbor` path re-exports), so
  both surfaces render values identically — ObjectId as its hex string, Binary as bytes.
  Previously the bridge round-tripped through serde_json and collapsed tagged values to
  `null`.
- The JSON bridge no longer panics on malformed extended JSON (`{"$oid": …}` with a bad
  payload) or unserializable BSON — both fall back to the structural conversion.

## 0.6.1 — 2026-06-25

- `AnyMongoType` declares `null_when: bson::Bson::Null`, so it implements `InvariantValue`
  (vantage-types 0.6.2) and participates in vantage-table's set-invariant enforcement.

## 0.6.0 — 2026-06-17

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.6 — 2026-06-02

- Track `vantage-table`'s new `TableSource::Source` associated type (set to `String`; no
  user-visible change).

## 0.5.5 — 2026-05-31

- Contained relations backed by native BSON arrays and documents, surfaced as editable sub-Vistas
  with eager `$set` writeback. Also lowers a YAML `contained:` section in `table_from_spec`. See the
  [contained relations guide](https://romaninsh.github.io/vantage/new-persistence/step9-contained-relations.html).

## 0.5.4 — 2026-05-30

- `MongoTableShell` implements
  [`TableShell::get_ref_target`](https://docs.rs/vantage-vista/0.5.1/vantage_vista/trait.TableShell.html),
  and the factory populates `VistaMetadata::references` — enabling
  [vantage-vista 0.5.1](https://docs.rs/vantage-vista/0.5.1/vantage_vista/)'s nested insert through
  relations. Tracks [vantage-table 0.5.4](https://docs.rs/vantage-table/0.5.4/vantage_table/).

## 0.5.3 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.2 — 2026-05-23

- Drops the `vantage_table::any::AnyTable` re-export from `prelude` — `AnyTable` is deleted upstream
  in [vantage-table 0.5.2](https://docs.rs/vantage-table/0.5.2/vantage_table/). Use
  `MongoDB::vista_factory().from_table(...)` for cross-driver wrapping.

## 0.5.1 — 2026-05-23

- Tracks [vantage-dataset 0.5.0](https://docs.rs/vantage-dataset/0.5/vantage_dataset/)'s `ImTable` /
  `ImDataSource` parametrization. No public API change in this crate.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.11 — 2026-05-18

- Tracks [vantage-vista 0.4.10](https://docs.rs/vantage-vista/0.4.10/vantage_vista/)'s
  schema-on-source refactor. `MongoTableShell` now owns its
  [`VistaMetadata`](https://docs.rs/vantage-vista/0.4.10/vantage_vista/struct.VistaMetadata.html)
  and implements the new `columns` / `references` / `id_column` shell methods.
  `mongodb.vista_factory().from_table(...)` / `from_yaml(...)` surface unchanged.
- Pins `vantage-vista = "0.4.10"`.

## 0.4.10 — 2026-05-17

- `MongoTableShell` ships the full Stage 5 query surface:
  [`add_order`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/struct.Vista.html#method.add_order)
  on any column (MongoDB sorts on any field — every column gets the
  [`ORDERABLE`](https://docs.rs/vantage-vista/0.4.9/vantage_vista/flags/constant.ORDERABLE.html)
  flag at construction),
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

## 0.4.9 — 2026-05-16

- `MongoTableShell` implements
  [`TableShell::get_ref`](https://docs.rs/vantage-vista/0.4.7/vantage_vista/trait.TableShell.html#method.get_ref)
  and `get_ref_kinds`: row-based reference traversal at the Vista layer. The shell converts the CBOR
  parent row into `Record<AnyMongoType>`, delegates to `Reference::resolve_from_row` on the wrapped
  typed table, and re-wraps via `MongoVistaFactory::from_table`.
- `MongoDB::eq_value_condition` implemented — builds `doc! { field: bson_value }` directly via
  `AnyMongoType::to_bson`, sidestepping the `Expression → MongoCondition` coercion that previously
  needed the panic-stub `From` impl.
- Pins `vantage-vista = "0.4.7"`, `vantage-table = "0.4.10"`.

## 0.4.8 — 2026-05-09

- Pins `vantage-types` to `>= 0.4.2` for consistency with the other backends after the
  `TerminalRender → RichText` migration.

## 0.4.7 — 2026-05-04

- Implements
  [`TableShell::driver_name`](https://docs.rs/vantage-vista/0.4.4/vantage_vista/trait.TableShell.html#method.driver_name)
  — `Vista::driver()` reports `"mongodb"` for collections wrapped through
  `MongoDB::vista_factory()`.
- Bumps minimum [`vantage-vista`](https://docs.rs/vantage-vista/0.4.4/) requirement to 0.4.4.

## 0.4.6 — 2026-05-04

- `MongoVistaSource` is now
  [`MongoTableShell`](https://docs.rs/vantage-mongodb/0.4.6/vantage_mongodb/struct.MongoTableShell.html),
  tracking the
  [`vantage-vista 0.4.3`](https://docs.rs/vantage-vista/0.4.3/vantage_vista/trait.TableShell.html)
  trait rename. The factory's surface is unchanged — `MongoDB::vista_factory().from_table(...)` and
  `from_yaml(...)` both still produce a `Vista`.

## 0.4.5 — 2026-05-04

New opt-in
[`vista`](https://docs.rs/vantage-mongodb/0.4.5/vantage_mongodb/struct.MongoVistaFactory.html)
feature: build a [`Vista`](https://docs.rs/vantage-vista/0.4.2/vantage_vista/struct.Vista.html) from
a typed `Table<MongoDB, E>` or from YAML, with full read+write CRUD, server-side `eq` filtering, and
nested-document column projection.

- `MongoDB::vista_factory()` returns a
  [`MongoVistaFactory`](https://docs.rs/vantage-mongodb/0.4.5/vantage_mongodb/struct.MongoVistaFactory.html);
  `from_table` and `from_yaml` both produce a `Vista`.
- YAML `mongo:` block carries `collection`. Per-column `mongo: { field }` renames a single BSON key,
  `mongo: { nested_path: address.city }` projects out of nested sub-documents — reads walk the path,
  writes rebuild sibling sub-docs, filters use dot-notation.
- BSON ↔ CBOR bridge in `vista::cbor`. Lossy paths (`ObjectId`, `DateTime`, `Decimal128`, `Regex`)
  collapse to their string representation; documented in module docs.
- Capabilities: `can_count`, `can_insert`, `can_update`, `can_delete` all true. `can_subscribe`
  deferred to change-streams work.
- YAML validation: empty `nested_path: ""` and empty segments (`a..b`, `.a`, `a.`) now error at spec
  load with the offending column named, so the mistake doesn't surface later as a malformed BSON
  filter.
- Off by default; non-vista users still don't depend on `vantage-vista`.

## 0.4.4 — 2026-04-25

- `From`/`Into<ciborium::Value>` impls on `AnyMongoType` so MongoDB tables can be wrapped via
  `AnyTable::from_table`. Round-trips via `serde_json::Value` (Bson and ciborium are both
  serde-friendly; same lossy bits as the existing JSON bridge).
- Pins `vantage-table = "0.4.4"` to keep the pair in lock-step.

## 0.4.3 — 2026-04-19

- Reference traversal now bridges `ObjectId` and `String` id-field boundaries via
  `related_in_condition`'s dual push.
- `impl From<MongoId> for AnyMongoType` so `c.id().eq(MongoId::parse(...))` dispatches to the right
  BSON type.
