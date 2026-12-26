# Changelog

## 1.4.0 — 2026-12-26

- `temporal` has a form for a length of time: `temporal::duration(&TimeDelta)` writes CBOR tag 1002 (`TAG_DURATION`), and `as_duration` reads it back, exact to the nanosecond. `as_duration` also reads SurrealDB's duration tags and text; a number without a unit isn't a duration.
- `temporal::parse_duration` reads `2h45m`, `1.5h`, `PT2H45M` and `02:45:00`. The error says what to write instead: `90` has no unit, `2:45` could be minutes or hours, and a month or a year has no fixed length. `format_duration` writes `2h45m`, and `format_duration_iso` writes `PT2H45M`.
- `temporal::duration_cell(column, value)` turns whatever a source holds in a duration column into the tag 1002 form. Null and empty text become null, and an error names the column.
- A `chrono::TimeDelta` field of an entity struct is read from any tagged duration in a CBOR record. It is written to one in serde's form, `[seconds, nanoseconds]`, which `duration_cell` turns into tag 1002 for a duration column. The field can't sit in a `#[serde(flatten)]` struct.
- `duration_cell` also takes serde's form for a `std::time::Duration` field, `{secs, nanos}`, so a struct with one can be written to a duration column. Such a field can't be read from a tagged duration in a CBOR record; use `TimeDelta` for a struct that is read too.
- **Breaking:** `PresentationDialect` and `BinaryDialect` render SurrealDB's duration tags 13 and 14 as ISO text, such as `PT2H45M`. Code that parsed the text or the `[seconds, nanoseconds]` list they gave before should call `parse_duration`. Tag 1002 is ISO text in every dialect.
- `json_to_cbor_with_hint` over a duration turns text into a duration. Text for the same length keeps the hint's own form, and text that can't be read stays text.

## 1.3.0 — 2026-12-03

- `BinaryDialect`: `PresentationDialect` with bytes as `{ "$binary": "<base64>" }` (standard alphabet, padded), the JSON form of bytes in fixtures and data scripts, bytes under a tag included. `PlainDialect` and `PresentationDialect` keep lowercase hex.
- `json_to_cbor_binary(value)`: `json_to_cbor`, reading a map whose only key is `$binary`, holding padded standard base64, as bytes. Any other map stays a map; `json_to_cbor` never reads `$binary`.
- The `serde` feature pulls in `base64` 0.22.

## 1.2.0 — 2026-11-20

- `temporal`: the carrier forms every driver emits for dates, times and instants. An instant is
  `Tag(0)` RFC 3339 in UTC with six fraction digits and `Z` (`2026-11-19T16:01:00.000000Z`), a
  date `Tag(1004)` (`2026-11-19`), a time of day `Tag(101)` (`16:01:00.000000`). `instant`,
  `date`, `time` build them; `as_instant`, `as_date`, `as_time` read any form a form, a script or
  an old fixture sends (offsets, naive text taken as UTC, `HH:MM`, `Tag(100)` dates, SurrealDB's
  `Tag(12)`). A date never reads as an instant, nor a midnight instant as a date;
  `midnight_date` is for a driver that stores dates that way.
- `coerce_<x>` proposes the `Tag(1004)` date first, then the `Tag(100)` one drivers decoded
  before it, and accepts `Tag(1004)` input.
- `chrono` is a plain dependency (`default-features = false`, `std`), no longer behind `serde`.

## 1.1.1 — 2026-11-16

- `paste` and `vantage-core` are no longer dependencies of the library: the
  `vantage_type_system!` expansion names them, so a crate that invokes it already depends on
  both.

## 1.1.0 — 2026-11-11

- `vantage_type_system!` generates a lenient `coerce_<x>(value) -> Option<Self>` next to every
  `from_<x>`, for values a form or script hands in as another shape: `"42"` for an integer,
  `"2026-12-10"` for a date or datetime, an integer for a float or decimal, a SurrealDB epoch
  datetime for an RFC 3339 one. It tries the strict `from_<x>` first, then each lenient form of
  the value through the same strict decode, so each driver's own type impl still decides what is
  valid. A datetime that is not exactly midnight UTC is never read as a date.
- `from_<x>`, `try_get` and `AnyX::from` are unchanged: reads stay strict.
- `LenientValue`, the trait that proposes the candidate forms, is implemented for
  `ciborium::Value` and, with the `serde` feature, `serde_json::Value`. Type systems over another
  value type (bson, DynamoDB) keep compiling; their `coerce_<x>` behaves like `from_<x>` until
  they override it.

## 1.0.3 — 2026-10-25

- Tests of one behaviour are folded into one test each (epoch-pair rendering, `changes_from`,
  entity rejection) and tests another test already covers are dropped: 113 tests become 99 with
  the same coverage. No API or behaviour change.

## 1.0.2 — 2026-10-25

- A test whose assertions another test already makes is dropped. No API or behaviour change.

## 1.0.1 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`; module docs added. No API or
  behaviour change.

## 1.0.0 — 2026-10-03

- Stable release. The API hasn't changed since 2026-08-09 (8 weeks); no code changes.
- Depends on `vantage-core` 1.0.0, `vantage-types-entity` 1.0.0.

## 0.6.8 — 2026-08-09

- `Record::changes_from(&before)` returns the fields that differ — the
  partial record that turns `before` into `self`. Write this instead of
  a whole entity: a whole-entity write reverts fields another writer
  changed while the caller was working, and saves back values the caller
  never read, including any the entity failed to parse and filled with a
  default. A field that disappeared is not reported, because a merge
  cannot express a removal.
- The `Any<Trait>` wrapper that `vantage_type_system!` generates now
  implements `PartialEq`, comparing the stored representation only. Its
  `type_variant` is an inference about the value and differs by how the
  value was built, so comparing it would report changes where the stored
  bytes are identical.

## 0.6.7 — 2026-07-27

- `cbor_id_to_string` renders a CBOR value as a **record id** — a cache key, a
  traversal target, a selection identity. Deliberately separate from
  `cbor_to_string` and not a substitute for it: the `Option` is load-bearing.
  `None` means "not a plausible id" (`Null`, `Float`, `Bytes`, `Array`, `Map`)
  so a caller can skip the row, where `cbor_to_string` would answer `""` and
  key a cache entry under the empty string. `Tag(8, [table, id])` renders
  `table:id`; any other tag is transparent.
- `record_to_json` and `hex_encode` are re-exported at the crate root. Both were
  already public in `cbor_json`, so callers had to reach through the module path.

## 0.6.6 — 2026-07-24

- `Tag(12)` epoch pairs keep their exact shape through an untouched
  round trip: a one-element `[seconds]` no longer normalizes into
  `[seconds, 0]` (the hint's own bytes reproduce verbatim when the
  string matches its rendering). Malformed payloads — extra elements,
  non-integer members — fall back to the plain rendering instead of
  being silently coerced.

## 0.6.5 — 2026-07-24

- SurrealDB epoch-pair datetimes (`Tag(12, [seconds, nanos])`) join the
  CBOR↔JSON bridge: `PresentationDialect` renders them as a lossless
  nanosecond RFC-3339 string, and `json_to_cbor_with_hint` re-encodes an
  (edited) string back to the same tag — an untouched field reproduces
  identical bytes, killing the phantom "unsaved change" for datetime
  columns. The conversions are exported (`tag12_to_rfc3339` /
  `rfc3339_to_tag12`) so UI crates stop carrying their own copies.
  Adds a no-default-features `chrono` dependency behind the `serde`
  feature.

## 0.6.4 — 2026-07-23

- `json_to_cbor_with_hint(value, hint)` — a hint-aware inverse of the
  `PresentationDialect` renderings that `json_to_cbor` (forward-only) can't
  undo. Given the tracked CBOR as a shape hint, a `"table:id"` string restores
  to `Tag(8, [table, id])`, a text-carrying tag (datetime/uuid/decimal/duration)
  re-wraps, and a scalar string coerces to the hinted int/float/bool. Falls
  back to `json_to_cbor` with no hint, so it's a strict superset. Fixes the
  `CBOR → JSON → edit → CBOR` round-trip that otherwise left record-id and
  typed fields comparing as permanently changed (phantom "unsaved change").

## 0.6.3 — 2026-07-16

- `cbor_json` module (behind the `serde` feature): one shared CBOR↔JSON walker with
  per-backend rendering policy expressed as a `CborDialect` trait (hooks for tags, bytes,
  non-finite floats, integers beyond u64, and map keys). Includes total `json_to_cbor`
  and `cbor_to_string`, plus `PlainDialect` (neutral defaults) and `PresentationDialect`
  (SurrealDB record ids as `"table:id"`, NONE as null, datetime/UUID/decimal/duration
  text kept, binary UUIDs as hex). Replaces the divergent hand-written walkers and the
  tag-lossy serde round-trips previously scattered across the driver crates.
- `vantage_type_system!`'s generated `From<Value>` constructs the `Any*` type directly
  instead of routing through `from_*(&value).expect(...)` — one less clone and no dead
  panic path.

## 0.6.2 — 2026-06-25

- `InvariantValue` trait: a value type's null check (`is_null`) and equality (`value_eq`) — the two
  operations `vantage-table` needs to enforce set invariants. Implemented for `serde_json::Value`
  and `ciborium::Value`, and emitted by `vantage_type_system!` for every generated `Any*Type` with
  an optional `null_when:` pattern for the null check (omitted for non-nullable representations,
  which are never null).

## 0.6.1 — 2026-06-17

- Internal dependency realignment for the coordinated 0.6 release; no public API changes.

## 0.6.0 — 2026-06-10

- New `TryIntoRecord` trait, the fallible counterpart to `TryFromRecord`. Serializing a serde
  entity into a `Record` now goes through `TryIntoRecord` and returns `Result` instead of
  panicking — so a failing `Serialize` (non-string map keys under JSON, a non-text CBOR key, an
  out-of-range number) becomes a recoverable error rather than a process abort deep inside a write
  path. CBOR map entries with non-text keys now error instead of being silently dropped.
- `IntoRecord` is now reserved for infallible conversions: type-system reshaping
  (`Record<T>` → `Record<U>`) and `#[entity]`-generated impls. The serde blanket impls moved to
  `TryIntoRecord`.
- `Entity` now requires `TryIntoRecord<Value>` instead of `IntoRecord<Value>`; the write paths
  (`insert` / `replace` / `patch` / `insert_return_id`) propagate the serialization error.

## 0.5.0 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.4.4 — 2026-05-23

- Doc comment refresh on the `Entity<ciborium::Value>` blanket — references the `Vista` boundary now
  that [vantage-table 0.5.2](https://docs.rs/vantage-table/0.5.2/vantage_table/) drops `AnyTable`.

## 0.4.3 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.2 — 2026-04-30

Catches up the crates.io release with the additions that landed locally in
[#214](https://github.com/romaninsh/vantage/pull/214) but never got their own version bump.

- New `RichText` / `Span` / `Style` types and a refactored `TerminalRender` trait —
  `render() -> RichText` instead of `render() -> String` plus a separate `color_hint()`. `Style` is
  semantic (`Default`, `Dim`, `Muted`, `Strong`, `Success`, `Error`, `Warning`, `Info`) — UI layers
  map to native presentation. `RichText` impls `Display` (writes the plain text), so existing
  string-shaped consumers keep compiling without code changes.
- Default `TerminalRender` impls migrated for `String`, `&str`, `i32` / `i64` / `f64`, `bool`,
  `Option<T>`, `serde_json::Value`, and `ciborium::Value`. Booleans render as `Style::Success` /
  `Style::Error`; nulls render as a dim em-dash.

## 0.4.1 — 2026-04-25

- `TerminalRender` impl for `ciborium::Value` so generic CLI/UI rendering keeps working when records
  flow through `AnyTable`.
- Blanket `From<ciborium::Value> for Record<ciborium::Value>` (and reverse), plus serde-blanket
  `IntoRecord<CborValue>` / `TryFromRecord<CborValue>` so any `Serialize + DeserializeOwned` entity
  auto-implements `Entity<CborValue>`.
