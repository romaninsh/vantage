//! Insert delivery: retries only when a repeat is safe, byte-identical
//! bodies across attempts, at most five attempts, `Retry-After` honoured.

mod support;

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ciborium::Value as CborValue;
use tokio::time::Instant;
use uuid::Uuid;
use vantage_api_client::{ApiInsertBlock, ResponseShape, RestApi, RestInsertEndpoint};
use vantage_types::Record;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A paused clock jumps to the next timer whenever the runtime waits on a
/// socket, so the client keeps no pooled connections and no keepalive timers
/// that could fire while a request is in flight.
fn no_idle_timers_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .tcp_keepalive(None)
        .build()
        .unwrap()
}

fn endpoint(server: &MockServer, block: &str) -> RestInsertEndpoint {
    endpoint_named(server, block, "events")
}

fn endpoint_named(server: &MockServer, block: &str, name: &str) -> RestInsertEndpoint {
    let api = RestApi::builder(server.uri())
        .response_shape(ResponseShape::BareArray)
        .http_client(no_idle_timers_client())
        .no_request_timeout()
        .build();
    let block: ApiInsertBlock = serde_yaml_ng::from_str(block).unwrap();
    api.insert_endpoint(&block, name).unwrap()
}

fn record(name: &str) -> Record<CborValue> {
    Record::from_iter([("name".to_string(), CborValue::Text(name.to_string()))])
}

/// Answers `failures` times with `status`, then 204.
async fn failing_then_ok(server: &MockServer, status: u16, failures: usize) {
    let seen = AtomicUsize::new(0);
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            if seen.fetch_add(1, Ordering::SeqCst) < failures {
                ResponseTemplate::new(status)
            } else {
                ResponseTemplate::new(204)
            }
        })
        .mount(server)
        .await;
}

async fn received(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

fn header_of(request: &Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .map(|v| v.to_str().unwrap().to_string())
}

#[tokio::test(start_paused = true)]
async fn an_insert_without_idempotency_is_not_retried() {
    // A retryable status on a table that never declared a repeat safe, and a
    // status no repeat can change on one that did.
    for (block, status) in [("{}", 503), ("{ idempotent: true }", 400)] {
        let server = MockServer::start().await;
        failing_then_ok(&server, status, 100).await;
        let ep = endpoint(&server, block);

        assert!(ep.send(&[record("a")]).await.is_err());
        assert_eq!(received(&server).await.len(), 1, "{block} on {status}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_insert_with_an_idempotency_key_retries_with_the_same_key() {
    let server = MockServer::start().await;
    failing_then_ok(&server, 408, 2).await;
    let ep = endpoint(&server, "{ batch: 2, idempotency_key: Idempotency-Key }");
    let ids = [Uuid::now_v7(), Uuid::now_v7()];

    ep.send_with_ids(&[record("a"), record("b")], &ids)
        .await
        .unwrap();

    let requests = received(&server).await;
    assert_eq!(requests.len(), 3);
    for r in &requests {
        assert_eq!(
            header_of(r, "idempotency-key"),
            Some(ids[0].to_string()),
            "every attempt carries the first record's id"
        );
        assert_eq!(r.body, requests[0].body);
    }
}

#[tokio::test(start_paused = true)]
async fn an_idempotent_insert_retries_with_identical_bytes() {
    let server = MockServer::start().await;
    failing_then_ok(&server, 500, 2).await;
    let ep = endpoint(&server, "{ idempotent: true, batch: 2, encoding: gzip }");

    ep.send(&[record("a"), record("b")]).await.unwrap();

    let requests = received(&server).await;
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].body, requests[0].body);
    assert_eq!(requests[2].body, requests[0].body);
}

#[tokio::test(start_paused = true)]
async fn retries_stop_after_five_attempts() {
    let server = MockServer::start().await;
    failing_then_ok(&server, 503, 100).await;
    let ep = endpoint(&server, "{ idempotent: true }");

    let started = Instant::now();
    let err = ep.send(&[record("a")]).await.unwrap_err();
    assert!(err.is_unavailable(), "{err}");
    assert_eq!(received(&server).await.len(), 5);
    assert_eq!(started.elapsed(), Duration::from_secs(1 + 2 + 4 + 8));
}

/// The lines the `tracing` subscriber writes, kept for the test to read.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// A 429 means the server refused the request without acting on it, so it is
/// resent even on a table that never declared a repeat safe. Each wait is
/// logged once, at INFO, with the server, the wait and the attempt.
#[tokio::test(start_paused = true)]
async fn retry_after_is_honoured_up_to_thirty_seconds() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // The second endpoint is named with a secret, in its path and its query:
    // the log line masks one and leaves the other out.
    for (asked, waited, name, block) in [
        (10, 10, "events", "{}"),
        (
            120,
            30,
            "events-s3cret?key=s3cret",
            "query: { key: s3cret }",
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(429).insert_header("Retry-After", asked.to_string()),
            )
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let ep = endpoint_named(&server, block, name);
        let debug = format!("{ep:?}");
        assert!(!debug.contains("s3cret"), "{debug}");

        let started = Instant::now();
        ep.send(&[record("a")]).await.unwrap();

        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_secs(waited) && elapsed < Duration::from_secs(waited + 1),
            "Retry-After {asked} waited {elapsed:?}"
        );
    }

    let retries: Vec<String> = captured
        .lines()
        .into_iter()
        .filter(|l| l.contains("retrying"))
        .collect();
    assert_eq!(retries.len(), 2, "{retries:#?}");
    assert!(retries[0].contains(" INFO "), "{}", retries[0]);
    assert!(
        retries[0].contains("events: 429 from 127.0.0.1, retrying in 10 s (attempt 2)"),
        "{}",
        retries[0]
    );
    assert!(
        retries[1].contains("events-***: 429 from 127.0.0.1, retrying in 30 s (attempt 2)"),
        "{}",
        retries[1]
    );
    assert!(!retries[1].contains("s3cret"), "{}", retries[1]);
}
