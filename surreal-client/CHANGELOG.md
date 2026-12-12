# Changelog

## 1.2.4 — 2026-12-12

- Fix: a reply over 16 MiB (a record holding a 20 MB file) dropped the connection with
  `Space limit exceeded: Message too long`. The WebSocket now takes messages and frames up to
  64 MiB; the 16 MiB was the WebSocket library's default, not SurrealDB's.

## 1.2.3 — 2026-11-20

- Fix: an error reply the server can't tie to a request (it couldn't decode the request, so it
  couldn't read its id) used to be dropped, leaving the request to wait out its deadline. When
  one request is waiting it now fails at once with the server's error. With several waiting the
  error is logged and they keep their deadline, since the others may still be applied. An error
  for an id nothing waits for is logged.
- Drops the unused `paste` and `vantage-core` dependencies.

## 1.2.2 — 2026-11-16

- Drops the unused `bincode`, `mobc` and `rust_decimal` dependencies, and the `pool` and
  `decimal` features that only enabled them: `pool` defined a `PoolConfig` nothing read, and
  `decimal` compiled nothing. Remove them from your feature list if you set them.

## 1.2.1 — 2026-11-13

- Fix (VAN-448): `record_range` rendered its bounds wrong. An exclusive start went out as `>start`
  instead of `start>`, and the inclusive and exclusive end forms were swapped.
- Fix (VAN-448): `run` sent `[func, args]` to the RPC; it takes `[name, version, args]`, so
  function arguments were read as the version.

## 1.2.0 — 2026-11-11

- A closed socket no longer hangs callers. When the reader loop stops (close frame, receive error,
  end of stream) the engine logs the reason once at WARN, fails every pending request with a
  `Connection` error ("connection lost (...) before the reply arrived; the request may or may not
  have been applied") and ends every live stream. A request in flight at the close is failed, never
  retried.
- A request deadline, `SurrealConnection::request_timeout(Duration)` (default 30 s,
  `connection::DEFAULT_REQUEST_TIMEOUT`). A socket that stops answering without closing (a
  half-open TCP connection after a laptop sleeps, a NAT timeout) used to hang the call while it
  held the engine lock, blocking every clone. Now a request with no reply by the deadline fails
  with the same "may or may not have been applied" `Connection` error, the socket is shut down as
  a close would, and the next call reconnects. A query that legitimately runs longer than 30 s
  needs a longer deadline.
- The next call after a close reconnects in place: a new engine signs in, selects the namespace
  and database, replays the session's `let` parameters and replaces the old one inside the shared
  mutex, so every clone and every `LiveStream` recovers together. Attempts back off 0.5 s, 1 s,
  2 s, then 4 s, shared by all clones; calls between attempts fail at once with the time left.
  One attempt is bounded at 5 s, so an unroutable host cannot hold the engine lock for the OS
  connect timeout. Transactions keep their own reconnect and fail fast on a dead socket.
- Behaviour changes. `LiveStream` now ends (`recv` returns `None`) when the connection closes;
  consumers resubscribe and re-read, as live queries are not re-established by the client.
  `kill()` returns `Ok` on a closed connection, since the query ended with the socket. Session
  parameters (`let`) are shared across clones of a client, as the `Clone` doc already said.
- `Engine::is_closed()`, a defaulted trait method (`false`), so existing engines compile
  unchanged. `WsCborEngine` and `DebugEngine` implement it.

## 1.1.0 — 2026-10-31

- Interactive transactions over the WebSocket CBOR engine: `begin`, `commit`, `cancel` and
  `query_cbor_in`, plus `supports_transactions` and `reconnect` (a fresh connection for a
  transaction of its own). Other engines refuse with "transactions are not supported by this
  engine".

## 1.0.2 — 2026-10-26

- Tests of one behaviour are folded into one test each (live stream frames, `escape_identifier`,
  `escape_record_id`, `query` results) and tests another test already covers are dropped: 95
  tests become 84 with the same coverage. No API or behaviour change.

## 1.0.1 — 2026-10-15

- The in-crate unit tests move to a blackbox suite under `tests/`, written from the README and run
  against a live SurrealDB. No API or behaviour change. The suite found that single-record calls
  given a `"table:id"` string address a table on SurrealDB 3; see VAN-447.

## 1.0.0 — 2026-10-10

- `LiveStream` sends `KILL` when dropped.
- `LiveStream::close()`.
- The mock engine supports live queries.
- `mocks::CallLog`: the mock engine and builder record each call, read with `call_log()`.

## 0.6.5 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0.

## 0.6.4 — 2026-08-07

- A DSN can select the authentication scope: `?auth=namespace` or `?auth=database`
  signs in at that level instead of as a root user. Cloud instances have no root
  user, so a connection string is now enough to reach one.
- New `escape_record_id` for the id half of a record id. It follows the
  `escape_identifier` rules, except that a numeric id stays bare: a numeric
  field name has to be quoted to parse, but `t:1` and `t:⟨1⟩` address different
  records (integer key vs string key).

## 0.6.3 — unreleased

- The JSON convenience transcoding routes through the shared `vantage-types` walker
  (`SurrealJsonDialect`); behavior unchanged (base64 bytes, `Tag(8)` → `"table:id"`,
  NaN/Infinity → null).

## 0.6.2 — unreleased

- `wss://` connections now work: `tokio-tungstenite` is built with the `rustls-tls-webpki-roots` feature,
  so TLS endpoints (including SurrealDB Cloud instances) no longer fail the handshake.
- JWT/token auth is implemented. `SurrealConnection::auth_token(..)` (and DSN token auth) now issue the
  SurrealDB `authenticate` RPC instead of erroring with "Unsupported authentication method", enabling
  connection to instances reached with a brokered access token.
- Token auth no longer issues a `use` after `authenticate`. A JWT is already scoped to the namespace
  and database carried in its claims, and re-selecting the namespace is a privileged action a
  database-scoped access actor isn't permitted to perform (SurrealDB answers with an IAM `NotAllowed`),
  which broke connecting to a Cloud instance with a brokered token when a namespace/database was set.

## 0.6.1 — 2026-07-16

- Live queries. `SurrealClient::live(resource)` issues a `LIVE SELECT` and returns
  a `LiveStream` of `Notification { action, record_id, data }`; `kill(id)` releases
  it. The `ws_cbor` engine's read loop now demultiplexes unsolicited notification
  frames (matched by live-query id) from ordinary responses, so a single WebSocket
  carries both. Backs the framework's `dio.watch()` over SurrealDB.

## 0.6.0 — unreleased

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No changes beyond 0.5.2.

## 0.5.2 — 2026-06-13

- Fixed [`escape_identifier`](https://docs.rs/surreal-client/0.5.2/surreal_client/fn.escape_identifier.html)
  emitting `\⟩` for an embedded closing bracket. On SurrealDB 3.x `\⟩` is an *invalid* escape inside
  `⟨…⟩`, so that output failed to parse — and because backslashes weren't doubled, a crafted `\⟩`
  collapsed and let the bracket close early, injecting arbitrary SurrealQL from an identifier (verified
  live). Backslashes are now doubled and `⟩` is emitted as the `\u{27E9}` unicode escape, the only form
  the lexer accepts. Identifier and record-id rendering both benefit, since they share this function.

## 0.5.1 — 2026-06-13

- [`escape_identifier`](https://docs.rs/surreal-client/0.5.1/surreal_client/fn.escape_identifier.html)
  is now public and is the single SurrealQL identifier-escaping authority. It also escapes reserved
  keywords (e.g. `SELECT`), so `vantage-surrealdb` can share it instead of carrying a weaker second
  copy. An embedded `⟩` is still backslash-escaped so it cannot terminate `⟨…⟩` quoting early.

## 0.5.0 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.4.3 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.4.2 — 2026-05-09

- `ws://` and `wss://` now route through the CBOR engine. `cbor://` remains as an alias.
- The JSON `WsEngine` is gone. CBOR is the only wire format.
- `Engine` trait: `send_message_cbor` is the real method; `send_message` is a default that
  transcodes JSON↔CBOR around it. `supports_cbor()` removed (always true).
- `SurrealClient::supports_cbor()` removed.
- `SurrealError::Rpc` variant removed.
- `RpcMessage`/`RpcResponse` types removed.
- New private `cbor_convert` module implements the JSON↔CBOR fallback used by the JSON convenience
  methods. SurrealDB recordids (Tag 8) are flattened to `"table:id"` strings; bytes are base64;
  other CBOR-only types are best-effort. Use `query_cbor` for full fidelity.

## 0.4.1 — 2026-05-03

- WebSocket message handlers (`ws`, `ws_cbor`, `ws_pool`) wrap their spawned futures with
  `tracing::Instrument::in_current_span()` so connection events stay attached to the trace that
  opened the connection.
- Replaced `println!` / `eprintln!` in the WS handlers with `tracing::debug!` / `warn!` so
  consumers' subscribers see them. `tracing` becomes a direct dependency.
- The JSON `WsEngine` no longer panics on malformed inbound payloads — bad JSON, missing `id`, and
  unexpected frames now log at `warn` / `debug` and the message is dropped instead of taking the
  entire message-handler task down.

## 0.4.0 — 2026-04-16

- Initial 0.4 release. Standalone SurrealDB client over WebSocket with CBOR transport — used by
  `vantage-surrealdb` and usable on its own.
