# Changelog

## 0.13.0 — 2026-12-26

- A column declared `TimeDelta` reads text in a response as a length of time, and compares by length. A request sends it as plain ISO text, `PT2H45M`, also in query forms and REST paths.
- DynamoDB tables can have `TimeDelta` fields, stored as ISO text in an `S` attribute. A number (`N`) isn't read as one. `eq` is done by DynamoDB on the stored text, so it finds only items stored in the form this crate writes.

## 0.12.0 — 2026-12-12

- `vantage_aws::sign` is public. `presign_v4` returns a URL with the SigV4 query parameters, so a
  browser or `curl` can fetch or upload an S3 object without credentials until it expires (1 s to
  7 days; anything else is an error).
- `sign_v4_with_payload_hash` signs a request whose body hash you supply. Pass `UNSIGNED-PAYLOAD`
  to stream an upload without reading it into memory first; the hash is returned and signed as
  `x-amz-content-sha256`.
- Locks vantage-vista 3.5.1.

## 0.11.5 — 2026-12-03

- Locks vantage-vista 3.5.0 and vantage-types 1.3.0.

## 0.11.4 — 2026-12-03

- Locks vantage-vista 3.4.0.

## 0.11.3 — 2026-11-28

- A DynamoDB write refused for falling outside a conditioned table's set ("Row does not belong to this set", "Item exists outside this set") carries the context `outside_set` with the table's name. Kinds and messages are unchanged.

## 0.11.2 — 2026-11-26

- Requires vantage-table 6.0.0. No code change; Cargo.lock refreshed.

## 0.11.1 — 2026-11-22

- Cargo.lock refreshed for vantage-core 1.5.0, vantage-api-pool 1.4.1 and vantage-table 5.1.0.
  No code change.

## 0.11.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<…>`. Use `.into_record()` for the row.
- A DynamoDB insert reports `Created` when `PutItem` wrote the item, or `Existed` with the stored
  item when its condition found the id already in the set. The other AWS tables still refuse
  inserts.
- Requests that got no response (connect, TLS, timeout, body read) fail `Unavailable`, and so do
  error responses with a retryable status (`408`, `429`, `5xx`) or a throttling or timeout error
  code (`ThrottlingException`, `ProvisionedThroughputExceededException`, `SlowDown`, …).
  `LimitExceededException` is not: several services use it for a hard quota.
- Requires vantage-api-pool 1.4.0, vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0,
  vantage-vista 3.0.0.

## 0.10.1 — 2026-11-17

- Lockfile follows the published feedback round-up crates; no code changes.

## 0.10.0 — 2026-11-16

Requires vantage-table 4.0.0, whose `TableSource` the prelude re-exports.

## 0.9.1 — 2026-10-31

Requires vantage-vista 2.6.0.

- Inside an `atomic` block the AWS vista writes directly and is reported as having no
  transactions.

## 0.9.0 — 2026-10-26

- S3 (REST-XML) and IAM (Query) requests honour `with_endpoint` and `AWS_ENDPOINT_URL`, as the
  JSON services already did. They used to go to `amazonaws.com` regardless.
- quick-xml 0.41 (RUSTSEC-2026-0194, RUSTSEC-2026-0195). XML text is read the same as before,
  including entity and character references (`&amp;`, `&#38;`) and whitespace around text.

## 0.8.1 — 2026-10-18

- Requires vantage-table 3.0.0.

## 0.8.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0: `fetch_next` is `fetch_cursor`, advertised only for S3
  `ListObjectsV2` tables (the last key as `start-after`, the limit as `max-keys`). `ListBuckets`
  no longer advertises `Cursor`, and a `limit` of 0 is an error.
- `Window` is not advertised: `fetch_window(0, n)` is answered from one listing, and any other
  offset is refused by Vista before a request.
- A condition takes `Eq` on a declared column or a `{placeholder}` in the request path. Any other
  column is an error.
- Request parameters (`logGroupNamePrefix`, `logGroupName`, `PathPrefix`, `UserName`,
  `GroupName`, `RoleName`, `prefix`, `delimiter`, `cluster`) are declared as hidden
  `request_param` columns, so a Vista condition can carry them.
- Join traversal is strict: relation targets declare their join columns as hidden columns.
- A client-side filter keeps a row lacking the field only for a `request_param` column, a path
  placeholder or an undeclared field.
- A dotted path into a declared column is refused as `Unimplemented`.
- `preview()` is `{query, note}`: `query` ends `(every page)` or `(first page)`, and `note` says
  row-field conditions are also applied to the rows.

### Other changes

- Vista 2.0 driver cleanup: builds against vantage-vista 2.0.0 and vantage-table 2.0.0.
- The cursor applies the table's own conditions to each page and takes the next token first, so
  a page no longer widens the set.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.7.1 — 2026-10-07

- Fixed: DynamoDB `delete_all` deleted rows that left the set between its scan and the delete; each delete is now conditional on the set.
- `AwsAccount`'s `ExprDataSource` builds on `vantage_expressions::execute_by_resolving` and `defer_execute`.

## 0.7.0 — 2026-10-07

- Fixed: DynamoDB insert silently overwrote an existing item (`PutItem`); it is now a conditional put
  that returns the stored item, or `Conflict` for an id outside the set.
- Delete and replace are conditional on the table's conditions; `get_value` honours them.
- DynamoDB patch is refused as `Unsupported` (was an unclassified error).
- `condition_equality` for `DynamoCondition::eq`; `can_confine_writes` is `true`.

## 0.6.10 — 2026-10-07

- Builds against the bumped vantage crates (edition 2024 workspace).

## 0.6.9 — 2026-10-04

- Error messages carry context fields instead of formatted text.
- Parameters resolve through `vantage_expressions::resolve_param`.

- Vista metadata comes from `Table::vista_metadata`.
- The DynamoDB id column comes from `Table::id_field_name`.
- Depends on `vantage-expressions` 1.0.1, `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.8 — 2026-10-03

- `Table::add_computed_column` columns reach the Vista.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.7 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0, `vantage-cli-util` 0.6.2.

## 0.6.6 — 2026-08-16

- `AwsTableShell` implements `preview_query`, decoding the table name into its
  service, target, protocol and array key, and listing the conditions the RPC
  would carry. A malformed table name reports its error here, before any
  request.

## 0.6.5 — 2026-08-12

- **Bug fix:** `AwsTableShell::get_ref_target` resolves relations whose target
  constructor returns a typed table. It went through an entity-typed downcast
  that failed, so a reference field's list of eligible rows came back as an
  error.

## 0.6.4 — 2026-07-23

- `AwsTableShell` implements `get_ref_target`, forwarding the bare relation
  target through the factory like `get_ref`. Fills the reference-dropdown
  (eligible-rows) path that previously fell back to `Unimplemented`.

## 0.6.3 — 2026-07-16

- CBOR↔JSON at the wire boundary uses the shared `vantage-types` walker: tagged values
  render their payload instead of collapsing to `null`, and the `json_to_cbor`
  `.expect()` is gone. The duplicate `cbor_to_string` renderers fold onto the shared one.

## 0.6.2 — 2026-07-15

- `AwsAccount::public(region)` — unsigned requests for anonymous access to
  public resources (the `aws s3 ls --no-sign-request` equivalent): no
  credentials to configure.
- Auto-pagination cursor in the table-name grammar:
  `{proto}/{array_key}@{request}={response}:{service}/{target}` (one name when
  the request and response fields match) re-issues the request with the
  response's continuation token folded back in until the listing is complete —
  one `list()`, as many HTTP requests as it takes.
- The S3 vista source defines its `fetch_next` cursor as the last key of the
  previous page (`start-after`), so a listing resumes from any key you already
  hold — including across process restarts.
- `s3::get_object(account, bucket, key)` — raw object-body fetch through the
  same (optionally unsigned) transport.
- `vantage_aws::prelude` — one use-line for the working set, including the
  `CborValueExt` record-value helpers.

## 0.6.1 — 2026-06-25

- `AnyDynamoType` declares `null_when: AttributeValue::Null`, so it implements `InvariantValue`
  (vantage-types 0.6.2) and participates in vantage-table's set-invariant enforcement.

## 0.6.0 — 2026-06-17

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.4 — 2026-06-02

- Track `vantage-table`'s new `TableSource::Source` associated type (set to `String`; no
  user-visible change).

## 0.5.3 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.1 — 2026-05-23

- `Factory::for_name` / `Factory::from_arn` now return
  [`Vista`](https://docs.rs/vantage-vista/0.4/vantage_vista/struct.Vista.html) directly — the dual
  AnyTable / Vista API from 0.4.10 collapses into a single Vista path. The `vista_for_name` /
  `vista_from_arn` shims are gone (rename callers to `for_name` / `from_arn`).
- The optional `vista` cargo feature is removed; the `vantage-vista` dependency is now
  unconditional. `vantage_aws::vista::*` is always available.
- `aws-cli` example drops its `required-features = ["vista"]` gate now that there's only one path.
- `dynamo-single-table` example removed — it was the last in-tree user of the legacy `model_cli`
  runner (the `AnyTable`-based one), and migrating it to `vista_cli` is left as a follow-up. The
  multi-service `aws-cli` example still demonstrates the same Vista patterns against real AWS
  endpoints.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle. No code changes beyond the dependency pin.

## 0.4.10 — 2026-05-23

The AWS backend now plugs into the universal Vista layer — wrap a typed `Table<AwsAccount, E>` with
[`AwsAccount::vista_factory().from_table(...)`](https://docs.rs/vantage-aws/0.4.10/vantage_aws/vista/struct.AwsVistaFactory.html#method.from_table)
and the resulting [`Vista`](https://docs.rs/vantage-vista/0.4/vantage_vista/struct.Vista.html)
carries the same column metadata, id field, title columns, and `with_one` / `with_many` relations as
the typed table.

- New `vista` cargo feature on `vantage-aws` (off by default) brings in
  [`vantage_aws::vista`](https://docs.rs/vantage-aws/0.4.10/vantage_aws/vista/index.html). The
  driver advertises `can_count` only — AWS is read-only at this stage; writes, ordering, search, and
  explicit paging all return `ErrorKind::Unsupported`.
- [`Factory::vista_for_name`](https://docs.rs/vantage-aws/0.4.10/vantage_aws/models/struct.Factory.html#method.vista_for_name)
  and
  [`Factory::vista_from_arn`](https://docs.rs/vantage-aws/0.4.10/vantage_aws/models/struct.Factory.html#method.vista_from_arn)
  mirror the existing `for_name` / `from_arn` dispatch but return `Vista`s instead of `AnyTable`s.
- `aws-cli` rewires onto
  [`vantage_cli_util::vista_cli`](https://docs.rs/vantage-cli-util/0.4/vantage_cli_util/vista_cli/index.html).
  Picks up the full grammar — operator suffixes (`field:lt=…`), sort selectors (`[+name]`), column
  overrides (`=col1,col2`), search (`?term`), aggregates (`@count`, `@sum:field`), and
  `--format=json|ndjson|cbor-diag` for non-table output. The example now lives behind the `vista`
  feature.
- S3 `301 PermanentRedirect` errors are translated into an actionable hint that names the bucket's
  actual region and tells you how to re-run — no more raw XML in the terminal.
- `TableSource::eq_value_condition` lets `Reference::resolve_from_row` push typed `CborValue` join
  values through without round-tripping via `to_string`, which mattered for relations whose key
  isn't text (timestamps, numeric ids).

## 0.4.9 — 2026-05-16

- Lambda's `Function` table drops the `with_foreign("log_group", …)` declaration: the typed-Table
  `with_foreign` mechanism is removed in `vantage-table 0.4.10` (cross-persistence refs move to the
  Vista layer). The inherent `Function::ref_log_group(aws)` helper still returns a
  `Table<AwsAccount, LogGroup>` for direct typed use; the universal-Vista form returns once
  `vantage-aws` gains a Vista factory.
- Pins `vantage-table = "0.4.10"`.

## 0.4.8 — 2026-05-14

- JSON-1.x `execute` now follows `nextToken` pagination directly (capped at 50 pages) — CloudWatch's
  `FilterLogEvents` and friends can return `events: []` plus a token while the log group is still
  being scanned, so a one-shot call would drop matches. Pages are merged under the operation's
  `array_key` and handed to `parse_records` as one synthesised response. Existing single-page
  protocols are unaffected. See
  [`vantage_aws::json1`](https://docs.rs/vantage-aws/0.4.8/vantage_aws/json1/index.html).
- New [`vantage-aws/TODO.md`](https://github.com/romaninsh/vantage/blob/main/vantage-aws/TODO.md)
  documents the composite-key `get_value` gap on DynamoDB single-table designs (UI sheets on
  HASH+RANGE tables hit `ValidationException` today) along with the proposed `DynamoId` widening and
  condition-merge fix.

## 0.4.7 — 2026-05-09

Auto-pagination for the JSON-1.x list endpoints — CloudWatch Logs and ECS now walk through
`nextToken` until exhausted, so calls like `streams_table(aws).get().await` return every stream in a
busy log group instead of just the first page. Behaviour-level breaking: anything that relied on
first-page-only as an implicit cap should switch to `with_max_pages(1)`.
([#231](https://github.com/romaninsh/vantage/pull/231))

- Opt in per-table by appending `@<cursor>` to the `array_key` in the table-name DSL:
  `json1/logStreams@nextToken:logs/Logs_20140328.DescribeLogStreams`. The bundled `models::ecs` and
  `models::logs` factories switched over — no caller change needed.
- New
  [`AwsAccount::with_max_pages(n)`](https://docs.rs/vantage-aws/0.4.7/vantage_aws/struct.AwsAccount.html#method.with_max_pages)
  caps the walk for accounts with thousands of resources, or for content-bearing reads where "all of
  it" isn't what you want. Default is unbounded; pages past the cap are silently dropped, so a
  caller can lean on it as a safety belt without changing error-handling.
- Other protocols (Query/IAM, REST-XML/S3, REST-JSON/Lambda) and asymmetric cursors (KMS's
  `Marker`/`NextMarker`, `GetLogEvents`'s forward/backward tokens) are still single-page — they need
  their own walk implementations.

## 0.4.6 — 2026-05-09

`AwsAccount` finally respects `AWS_PROFILE` and SSO; DynamoDB picks up `begins_with` plus a fix for
`find_some` with filters. ([#230](https://github.com/romaninsh/vantage/pull/230))

- `AwsAccount::from_credentials_file()` reads `AWS_PROFILE` (default `"default"`) instead of always
  taking `[default]`. For profiles whose creds don't live in `~/.aws/credentials` it shells out to
  `aws configure export-credentials --format env`, which is the AWS CLI's stable handover format and
  knows how to materialise SSO tokens, assumed-role chains, and `credential_process` output. So
  `AWS_PROFILE=<sso-profile> cargo run` works as long as `aws sso login` is current. New
  [`AwsAccount::from_profile(name)`](https://docs.rs/vantage-aws/0.4.6/vantage_aws/struct.AwsAccount.html#method.from_profile)
  lets you pick a profile without touching env vars. The README's "no AWS_PROFILE / SSO /
  assume-role" v0 caveat is now stale.
- `mise.toml` pins `aws` as a tool dep because of the shell-out — install it via `mise install` if
  you don't already have it.
- New
  [`DynamoCondition::begins_with(field, prefix)`](https://docs.rs/vantage-aws/0.4.6/vantage_aws/dynamodb/enum.DynamoCondition.html#variant.BeginsWith)
  for sort-key prefix filtering — needed for any single-table design that scopes entities by `SK`
  prefix.
- Bug: `find_some` was passing `Limit=1` even when a filter was set. DynamoDB applies
  `FilterExpression` _after_ `Limit`, so `Scan(Limit=1)` with a filter routinely returned zero items
  even when matches existed further down the partition. Fixed by dropping the limit when a filter is
  present and letting `transport::scan` paginate; the first match is still consumed.
- New `vantage-aws/examples/dynamo-single-table.rs` — a worked CLI over one DynamoDB table holding
  seven logical entities (`product`, `version`, `deployment`, `environment`, `team`, `subscription`,
  `dataport`) distinguished by `PK` / `SK` prefix conventions. Drives the same `model_cli` runner as
  `aws-cli`. `vantage-aws/examples/aws-dynamo.rs` is a smaller list-and-scan walker for any DynamoDB
  account.
- `DynamoId` is partition-key-only in v0, so listing per-product entities globally collapses entries
  into the same `IndexMap` key. Traversing through a parent (`product[N] :versions`) narrows scope
  and the collapse stops mattering. Composite-key `DynamoId` is next.

## 0.4.5 — 2026-05-04

A typed DynamoDB persistence backend — sibling to the existing list-API surface in
`models::dynamodb`. Items have a typed `AttributeValue` representation, native key/filter
expressions, and full CRUD semantics, none of which fold cleanly into the
`AwsAccount`-as-`TableSource` shape — so DynamoDB lives as its own
[`vantage_aws::dynamodb`](https://docs.rs/vantage-aws/0.4.5/vantage_aws/dynamodb/) module with its
own `TableSource` impl.

- New [`DynamoDB`](https://docs.rs/vantage-aws/0.4.5/vantage_aws/dynamodb/struct.DynamoDB.html) data
  source: cheap to clone, wraps an existing `AwsAccount` for credentials and signing.
- New
  [`AttributeValue`](https://docs.rs/vantage-aws/0.4.5/vantage_aws/dynamodb/enum.AttributeValue.html)
  typed enum mirrors the wire shape (`S`, `N`, `B`, `BOOL`, `NULL`, `L`, `M`, `SS`, `NS`, `BS`); a
  `vantage_type_system!` invocation produces the matching `DynamoType` trait, `AnyDynamoType` value,
  and variants enum, with per-type impls for `String`, `i32`, `i64`, `f64`, `bool`, `Vec<u8>`, and
  `Option<T>`.
- Read/write path covers `Scan` (list / count / sample), `GetItem` (point read), `PutItem` (insert
  and replace), and `DeleteItem`. `delete_table_all_values` walks the scan and deletes per-item — no
  native bulk delete.
- New
  [`DynamoCondition`](https://docs.rs/vantage-aws/0.4.5/vantage_aws/dynamodb/enum.DynamoCondition.html)
  carries a rendered expression plus its `ExpressionAttributeNames` / `ExpressionAttributeValues`
  maps; v0 ships `eq` only, with `gt` / `between` / `in_` / `begins_with` landing alongside
  Scan/Query filter execution.
- New [`DynamoId`](https://docs.rs/vantage-aws/0.4.5/vantage_aws/dynamodb/struct.DynamoId.html)
  primary-key type — partition-key-only and string-form in v0; composite (partition + sort) keys are
  next.
- New `AwsAccount::with_region(region)` returns a copy with the region overridden — useful when
  credentials come from `~/.aws/credentials` but the target region differs from the profile default
  (e.g. a test fixture provisioned in a fixed region regardless of the developer's local config).
- Added `paste` dependency (used by the `vantage_type_system!` macro expansion).
- Live integration tests against a real DynamoDB account (`tests/dynamodb_live.rs`); auto-skip when
  AWS credentials aren't configured. The accompanying `test-tf/dynamodb.tf` provisions two
  `PAY_PER_REQUEST` tables (`<name>-products`, `<name>-orders`) for exercising the round-trip.
- Aggregations (`sum` / `min` / `max`), `patch` (UpdateItem), key-generation insert, relationship
  traversal, and binary `B` / `BS` wire codec are stubbed — they error loudly so callers can't
  accidentally rely on them.

## 0.4.4 — 2026-05-02

Three more AWS wire protocols and three more model trees — S3, Lambda, DynamoDB — wired into the
same `Factory` / `from_arn` surface as the IAM/ECS/CloudWatch models.
([#216](https://github.com/romaninsh/vantage/pull/216))

- New `restxml/` protocol prefix, used by S3. Target syntax is
  `restxml/<array_key>:<service>/<METHOD> <path>?<static-query>` — conditions whose name matches a
  `{Placeholder}` segment fill the path; everything else appends to the query string. The transport
  adds `x-amz-content-sha256` to the signed headers (mandatory on S3, harmless elsewhere); the
  response parser strips the XML root and supports dotted lookup so callers can target nested arrays
  like `Buckets.Bucket`.
- New `restjson/` protocol prefix, used by Lambda. Same request shape as `restxml/` (reuses the
  path-template builder) but parses a JSON response. No content-sha256 header — Lambda doesn't
  require it.
- New `json10/` protocol prefix, used by DynamoDB. Differs from `json1/` only in the
  `application/x-amz-json-1.0` content type, so it shares the JSON-1.1 transport via a new
  `json_aws_call(..., content_type)` helper. Parse path is identical to `json1/`.
- New `vantage_aws::models::s3` submodule: `buckets_table` (`ListBuckets`) + `objects_table`
  (`ListObjectsV2`, requires `Bucket`). `Bucket` carries an `objects` `with_many` relation.
  Path-style addressing only — cross-region buckets surface AWS's 301 verbatim with the home-region
  endpoint in the error body, so the caller can re-point `AwsAccount`'s region.
- New `vantage_aws::models::lambda` submodule: `functions_table` (`ListFunctions`) + `aliases_table`
  / `versions_table` (per function). `Function` carries `aliases` and `versions` `with_many`s plus a
  cross-service `log_group` `with_foreign` that resolves to the matching CloudWatch group at
  `/aws/lambda/<FunctionName>` via a deferred expression — projects `FunctionName` from the source
  row, prefixes it, and hands the result to `logGroupNamePrefix` for AWS-side narrowing.
- New `vantage_aws::models::dynamodb` submodule: `tables_table` (`ListTables`). The list-side
  response is just an array of strings, so v0 surfaces `TableName` only; richer `DescribeTable`
  metadata is a follow-up.
- `Factory::known_names` picks up six new entries: `s3.bucket(s)`, `lambda.function(s)`,
  `dynamodb.table(s)`. Sub-resources (`s3.object`, `lambda.alias`, `lambda.version`) intentionally
  aren't exposed top-level — listing them standalone needs a parent filter, so they're reachable
  only via traversal. `Factory::from_arn` learns four new ARN shapes (S3 object, S3 bucket, Lambda
  function, DynamoDB table).
- `dispatch::lookup_path` — small helper that walks dotted paths through `serde_json::Value`.
  Adopted by `json1::parse_records` and the new REST parsers so the same `array_key` syntax works
  across protocols.

## 0.4.3 — 2026-04-30

`vantage-aws` picks up a generic, type-erased model factory and the AWS-side machinery to back the
new model-driven CLI in `vantage-cli-util`. ([#215](https://github.com/romaninsh/vantage/pull/215))

- New `vantage_aws::models::Factory` — dotted-string lookup (`iam.user`, `log.group`, `ecs.cluster`,
  …) to `AnyTable` plus a single `Factory::from_arn` entry point. Singular forms drop into
  `FactoryMode::Single`, plural into `FactoryMode::List`. Models whose AWS API requires a parent
  filter aren't exposed top-level; they're reachable via traversal:
  - `iam.user … :access_keys` (`ListAccessKeys` needs `UserName`)
  - `log.group … :streams` (`DescribeLogStreams` needs `logGroupName`)
  - `log.group … :events` (`FilterLogEvents` needs `logGroupName`)
  - `ecs.cluster … :services` (`ListServices` needs `cluster`)
  - `ecs.cluster … :tasks` (`ListTasks` needs `cluster`)
- New per-entity `from_arn(arn, aws) -> Option<Table<…>>` on `User`, `Group`, `Role`, `Policy`,
  `InstanceProfile`, `AccessKey`, `LogGroup`, `LogStream`, `Cluster`. Each parses its own ARN shape
  and returns a pre-conditioned table. `Factory::from_arn` walks them in order.
- `ecs::clusters_table` gains the previously-missing
  `with_many("services", "cluster", services_table)` and
  `with_many("tasks", "cluster", tasks_table)` so cluster traversal hits the registered relations.
- Existing IAM / Logs models pick up `with_title_column_of` for the columns worth showing in lists
  (`Path`, `CreateDate`, `UserName`, `Status`, `PolicyName`, `IsAttachable`, …). Long, noisy, or
  always-empty columns (`Arn`, `AssumeRolePolicyDocument`, `PasswordLastUsed`, log message body)
  stay hidden by default and surface when you drill into a single record.
- New `TableSource::eq_condition` impl on `AwsAccount` — builds an `AwsCondition::Eq` from raw
  strings so the generic CLI's `add_condition_eq` works without reaching into the backend's
  expression type.
- `AwsAccount::list_table_values` now post-filters records by any `Eq` condition whose field appears
  on the records. AWS APIs only push down their own request-param filters (`PathPrefix`,
  `logGroupNamePrefix`, `cluster`); eq conditions on actual record fields (`UserName`, `Path`,
  `clusterArn`) used to be silently dropped on the wire. Fields not on any record are assumed to be
  request params and skipped (no over-filtering on `PathPrefix` etc.). Also makes the
  deferred-subquery path under `:relation` resolve correctly when the source is narrowed in-memory.
- `examples/aws-cli.rs` rewritten as a thin adapter around `vantage_cli_util::model_cli::run` — same
  end-to-end paths as before plus filters / index / column-overrides / ARN-as-first-argument. The
  previous clap subcommand surface is gone; everything goes through the generic argv parser.
- Pins `vantage-table = "0.4.8"` for the new `TableLike` reflection methods +
  `with_title_column_of`.

## 0.4.2 — 2026-04-29

AWS Query protocol (form-encoded request, XML response) lands alongside the existing JSON-1.1
transport, plus an IAM submodule that uses it. Same `AwsAccount` is the `TableSource` for both —
relations span protocols freely. ([#212](https://github.com/romaninsh/vantage/pull/212))

- The protocol is encoded as a prefix in the table name. Existing tables get `json1/` (e.g.
  `json1/logGroups:logs/Logs_20140328.DescribeLogGroups`); new IAM tables use `query/` (e.g.
  `query/Users:iam/2010-05-08.ListUsers`). `AwsAccount::execute_rpc` and `parse_records` match on
  the prefix and dispatch.
- New `src/query/` mirrors `src/json1/` — `transport.rs` for the signed POST, `mod.rs` with
  `execute` + `parse_records`. Same hand-rolled SigV4 signer powers both protocols. Responses are
  XML; `query/xml.rs` normalises them to `serde_json::Value` by stripping `{Action}Response` /
  `{Action}Result` wrappers and hoisting `<member>` collections into JSON arrays.
- Global services (IAM today, STS later) get a one-line override in `query/transport.rs`: served
  from `iam.amazonaws.com` (no region in the host) and signed with `us-east-1` regardless of the
  configured region.
- New `vantage_aws::models::iam` submodule with six top-level tables: `users_table`, `groups_table`,
  `roles_table`, `policies_table`, `access_keys_table`, `instance_profiles_table`. One
  `AttachedPolicy` struct shared across `ListAttachedUserPolicies` / `ListAttachedGroupPolicies` /
  `ListAttachedRolePolicies` (same response shape, different action per source).
- IAM relations on entity factories: `User` → `groups`, `access_keys`, `attached_policies`; `Group`
  → `attached_policies`; `Role` → `attached_policies`, `instance_profiles`. Both `with_many`
  traversal and `User::ref_*` / `Group::ref_*` / `Role::ref_*` entity-in-hand forms work — the
  ref-\* form is the right tool for IAM since `ListUsers` / `ListRoles` ignore name filters and
  return the whole account.
- **Reorganised**: `models::log_*` collapses into `models::logs::*` — `log_groups_table` becomes
  `logs::groups_table`, etc. Lets the IAM `groups_table` live cleanly under `models::iam::` without
  a name clash, and matches the `models::ecs::*` shape from 0.4.1. Existing call sites need to
  update imports.
- `query::parse_records` treats an empty string at the array key as an empty array. `<Foo/>`
  (self-closing) is what IAM returns for an empty list and the XML normaliser surfaces that as `""`
  — `list-groups` on an account with no IAM groups now returns "No records found." instead of an
  obscure decode failure.
- `examples/aws-cli.rs` picks up `list-users`, `list-policies` (`--scope`), `list-roles`
  (`--path-prefix`), `list-access-keys` (`--user`), `traverse-user-policies`,
  `traverse-user-access-keys`, `traverse-role-policies`, `traverse-role-profiles`. Log commands
  renamed to free up `list-groups` for IAM.

## 0.4.1 — 2026-04-28

More built-in models — CloudWatch `LogStream`, plus an ECS submodule covering clusters, services,
tasks, and task definitions. The `parse_records` path now wraps scalar array elements (which is what
AWS's ECS `List*` APIs return) so they look like ordinary single-field rows.

- New `vantage_aws::models::log_stream` — `LogStream` + `log_streams_table` (`DescribeLogStreams`,
  requires `logGroupName`). `LogStream::ref_events` derives the log group from the stream's ARN;
  `ref_events_in` lets the caller pass it. Both narrow `FilterLogEvents` via `logStreamNamePrefix`.
- `LogGroup` gains a `streams` `with_many` relation alongside the existing `events` one, plus a
  typed `LogGroup::ref_streams()`.
- New `vantage_aws::models::ecs` submodule:
  - `Cluster` + `clusters_table` (`ListClusters`). Methods: `name()` (parsed from ARN),
    `ref_services()`, `ref_tasks()`.
  - `Service` + `services_table` (`ListServices`, requires `cluster` condition). `name()` helper.
  - `Task` + `tasks_table` (`ListTasks`, requires `cluster` condition; supports `serviceName` /
    `family` / `desiredStatus` filters). `task_id()` helper.
    `ref_log_events(aws, log_group_name, prefix)` returns a `FilterLogEvents` table narrowed by
    `logStreamNamePrefix` — caller supplies the prefix because ECS streams put `taskId` at the _end_
    of the name (`<streamPrefix>/<container>/<taskId>`) and AWS only supports prefix matching.
  - `TaskDefinition` + `task_definitions_table` (`ListTaskDefinitions`).
- `parse_records` wraps scalar (string / number) array entries as `{<id_field>: value}` records —
  the ECS `List*` APIs return arrays of ARN strings rather than objects, so without this wrap the
  response would error.
- `examples/aws-cli.rs` gains `list-streams`, `traverse-streams`, `list-clusters`, `list-services`,
  `list-tasks` (with `--service` / `--family` / `--status`), `list-task-defs` (with
  `--family-prefix`).

## 0.4.0 — 2026-04-27

First release — incubating. Read-only AWS JSON-1.1 RPC backend that exposes AWS APIs (CloudWatch
Logs, ECS, DynamoDB control plane, KMS, …) as Vantage `TableSource`s. `AwsAccount` _is_ the source;
per-operation config lives in the table name (`array_key:service/target`).

- `AwsAccount` with three credential entry points: `from_env()` (standard env vars),
  `from_credentials_file()` (`[default]` profile in `~/.aws/credentials`; region resolves through
  `AWS_REGION` → `AWS_DEFAULT_REGION` → `~/.aws/config` `[default]`), and `from_default()` (env
  first, file fallback). Named profiles, SSO, assume-role, IMDS — out of v0.
- Hand-rolled SigV4 in `src/sign.rs`, no `aws-sdk-*` / `aws-sigv4` dep — just `hmac` / `sha2` /
  `hex`. Pinned to AWS's canonical-example fixture. Civil-time conversion is hand-rolled too
  (Hinnant's `days_from_civil`) so we stay off `chrono` / `time` for one function.
- `AwsCondition` with `Eq` (folds into the JSON request body), `In` (literal set; must collapse to a
  single value at execute time), and `Deferred` (subquery, resolved at execute time). AWS APIs only
  accept exact-match filters, so multi-value conditions error loudly.
- `AwsOperation` blanket trait so `column.eq(value)` / `column.in_(subquery)` works against any
  `Expressive<ciborium::Value>`.
- `TableSource` impl: `list_table_values` with deferred-condition resolution,
  `column_table_values_expr` for relation traversal, `related_in_condition` so `with_one` /
  `with_many` traversal works without AWS-side joins. Writes (`insert` / `replace` / `patch` /
  `delete`) and aggregations (`sum` / `min` / `max`) intentionally error.
- Built-in CloudWatch models in `vantage_aws::models`: `log_groups_table` / `log_events_table`
  (`DescribeLogGroups` / `FilterLogEvents`), with an `events` `with_many` relation between them and
  a typed `LogGroup::ref_events()` for the entity-in-hand case.
- `examples/aws-cli.rs` — `list-groups`, `list-events`, `traverse`, `--region` override. Output via
  `vantage_cli_util::print_table`, so the demo exercises the same `Table` / `TableSource` machinery
  the rest of the framework uses.
- CI workflow (`.github/workflows/aws.yaml`) runs the demo CLI against a live AWS account
  (`list-groups`, `list-groups --prefix /aws/lambda/`, `traverse`) on every PR — catches signature
  regressions and wire-format drift the offline tests miss.
