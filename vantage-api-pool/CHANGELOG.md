# Changelog

## 1.4.2 — 2026-12-22

- Fix: a transport error's text gives the reason a request failed, such as a refused connection, a
  host name that doesn't resolve or an untrusted certificate. It used to read only
  "error sending request". The request URL still stays out of it. A request or HTTP client that
  can't be built gives its reason too.

## 1.4.1 — 2026-11-22

- The back-off schedule comes from `vantage_core::Backoff`; no behaviour or API change.
- Requires vantage-core 1.5.0.

## 1.4.0 — 2026-11-22

- `is_retryable_status(status)` is public: `true` for `408`, `429` and `5xx`, the statuses a retry
  may fix. Drivers use it to mark failures `Unavailable` the same way the pool retries them.
- `is_transient_reqwest_error(&e)` is public: every `reqwest` send or body error is transient
  except a builder error. Drivers that call `reqwest` directly use it instead of their own copy.
- New final `ErrorKind::Build`: a request `reqwest` could not build (bad header or URL), a failed
  default HTTP client build, or a closed semaphore. These were retryable `Transport` errors; they
  are no longer retried and `is_final()` is true.

## 1.3.0 — 2026-11-13

- `ResilientClientBuilder::configure_http` runs a closure over the default client's
  `reqwest::ClientBuilder` when it is built on the first request, so a caller can set a redirect
  policy (or anything else) without giving up the deferred build. A client passed to
  `http_client` is untouched.

## 1.2.0 — 2026-11-10

- `ClientError::retry_after` carries the response's `Retry-After`, so a caller running its own
  retry loop over a single attempt can honour it.
- A transport error's text no longer includes the request URL, which can carry a credential in
  its query; `TransportEvent::Failed` observers and callers see the cause without it.

## 1.1.0 — 2026-10-28

- `TokenBucket` is public (`new`, `try_take`) so a server can answer 429 with the wait as
  `Retry-After`. `ResilientClient` behaves as before.
- `TokenBucket::refund` gives a taken token back, capped at the burst: a server can charge an
  attempt up front and return the token when it turns out free.

## 1.0.2 — 2026-10-14

- The in-crate unit tests move to the blackbox suite under `tests/`; comments trimmed. No API or
  behaviour change.

## 1.0.1 — 2026-10-14

- Test clients skip system proxies; no library changes.

## 1.0.0 — 2026-10-11

- **Breaking:** the legacy `AwwPool` / `PoolApi` stack is removed (modules `aww_pool`, `pool_api`,
  `client_pool`, `eventual_request`, `matcher`, `paginator`, `rate_limit`, `stats`);
  `ResilientClient` is the only transport.
- **Breaking:** `#[non_exhaustive]` on `ErrorKind`, `ClientError`, `TransportEvent` (and its
  struct variants), `BreakerState`, `RetryMode`, `BreakerMode`, `RetryPolicy`, `CallPolicy`.
- **Breaking:** requests time out after 30 s by default; `request_timeout(..)` and
  `no_request_timeout()` on the builder. A client passed to `http_client(..)` keeps its own.
- **Breaking:** the default `reqwest::Client` is built on the first request, not by `build()`; a
  build failure is a retryable `Transport` error.
- **Breaking:** `ErrorKind::Closed` removed; nothing produced it.
- Constructors: `RetryPolicy::new`, `CallPolicy::new`, `RetryMode::until_cancelled`,
  `ClientError::new` / `with_body`, `TransportEvent::{succeeded, failed, retry_scheduled,
  breaker_opened, rows_pulled}`.
- `AuthFuture` re-exported at the crate root.
- Every public item is documented.
- Dependencies trimmed to `anyhow`, `reqwest`, `tokio`.

## 0.6.4 — 2026-10-05

- Rust edition 2024.

## 0.6.3 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0.

## 0.6.2 — 2026-09-16

- `TransportEvent::Cancelled`: reported when a call's future is dropped
  between `Started` and the attempt landing, so every `Started` has a
  terminal event.

## 0.6.1 — 2026-09-16

- `ResilientClient` — async-native HTTP transport that replaces the worker-pool
  + oneshot-matcher model (`AwwPool` / `HttpClientPool` / `EventualRequest`).
  Concurrency is bounded by a semaphore (per-API parallelism cap), and the
  genuinely-valuable policies are inline middleware: retry with exponential
  backoff + jitter on 429/5xx/network (honoring `Retry-After`, bounded by
  `max_retries`), auth-token refresh on 401 (re-acquire + replay), and a circuit
  breaker (fail fast after N consecutive failures, half-open probe after a
  cooldown). Cancellation is structural — drop the future, drop the request.
  Covered by wiremock contract tests. The old `AwwPool` path is unchanged and
  will be retired once consumers (the Vantage REST datasource, the desktop app)
  migrate onto `ResilientClient`.
- `ResilientClient::execute_with(&CallPolicy, ..)`: per-call retry mode
  (`None`, `Bounded`, `UntilCancelled`) and breaker mode (`FailFast`,
  `WaitForProbe`). `execute` is unchanged.
- Breaker cooldown doubles after each failed probe (`circuit_breaker_growing`,
  `default_breaker`); a success resets it.
- `ClientError { kind, attempts, body }` replaces `anyhow::Error` from
  `execute`; `body` is the first 2 KiB of the failing response.
- `TransportObserver` hook: per-attempt start/success/failure, retries and
  breaker transitions, plus caller-reported `RowsPulled` / `WritePushed`.
  `on_event` runs on the request path: it must not block, await or re-enter
  the client. `BreakerOpened` repeats on every failed probe.
- `rate_limit(per_second)` token bucket per client.
- `breaker_state() -> Option<BreakerState>` and `in_flight()` for consumers
  that poll instead of following events.
- A semaphore permit covers only the request, not breaker cooldowns or retry
  back-offs, so a fail-fast caller is never queued behind a waiting one.
- Breaker failures are 5xx and transport errors only. A 4xx closes an open
  breaker without clearing the failure run; 408 and 429 leave it untouched.
- `Retry-After` is clamped to the call policy's back-off ceiling.

## 0.6.0 — 2026-06-17

- Coordinated 0.6 release; internal dependencies realigned to 0.6. No public API changes.

## 0.5.3 — 2026-06-02

- Track `vantage-table`'s new `TableSource::Source` associated type (set to `String`; no
  user-visible change).

## 0.5.2 — 2026-05-23

- Align all internal dependency versions to 0.5+. No public API changes.

## 0.5.0 — 2026-05-23

- Bumped to the 0.5 line to track
  [vantage-table 0.5.0](https://docs.rs/vantage-table/0.5.0/vantage_table/)'s opening of the
  `AnyTable` decommission cycle, aligning with the rest of the workspace. No code changes beyond the
  dependency pin.

## 0.1.4 — 2026-05-16

- Internal dependency version refresh; no public API changes.

## 0.1.3 — 2026-05-09

- Pins `vantage-types` to `>= 0.4.2`.

## 0.1.2 — 2026-05-03

- HTTP worker pool, request/response matcher, and all paginator variants now wrap their spawned
  futures with `tracing::Instrument::in_current_span()` so the caller's span follows the future
  across the `tokio::spawn` boundary. Any tracing layer the consumer installs sees background-task
  events as descendants of the originating request.
- `eprintln!` calls in the worker, matcher, and retry paths replaced with `tracing::warn!` /
  `error!` so subscribers actually see them. `tracing` becomes a direct dependency.

## 0.1.1 — 2026-04-19

- Pinned dependency versions for crates.io publishing.
