//! REST tables that insert through `api.insert`, and insert-only tables.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use serde_json::json;
use support::{mount, requests, test_client};
use vantage_api_client::{ResponseShape, RestApi, RestApiVistaFactory, RestApiVistaSpec};
use vantage_core::Priority;
use vantage_dataset::Inserted;
use vantage_dataset::traits::{InsertableValueSet, ReadableValueSet, WritableValueSet};
use vantage_types::Record;
use vantage_types::temporal::duration;
use vantage_vista::{Capability, TableShell, Vista, VistaFactory};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn api(server: &MockServer) -> RestApi {
    RestApi::builder(server.uri())
        .response_shape(ResponseShape::BareArray)
        .http_client(test_client())
        .build()
}

fn build(server: &MockServer, yaml: &str) -> vantage_core::Result<Vista> {
    let spec: RestApiVistaSpec = serde_yaml_ng::from_str(yaml).unwrap();
    RestApiVistaFactory::new(api(server)).build_from_spec(spec)
}

fn record(name: &str) -> Record<CborValue> {
    Record::from_iter([("name".to_string(), CborValue::Text(name.to_string()))])
}

const EVENTS: &str = "
name: events
api:
  insert: { method: POST }
columns:
  name: { type: string }
";

#[tokio::test]
async fn rest_insert_posts_the_record_as_json() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/events"))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;

    let events = build(&server, EVENTS).unwrap();
    assert!(events.capabilities().has(Capability::Insert));
    events.insert_return_id_value(&record("x")).await.unwrap();

    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body, json!({"name": "x"}));
}

/// The body carries ISO 8601 whatever form was given, and the outcome the carrier.
#[tokio::test]
async fn rest_insert_sends_a_duration_as_iso() {
    let server = MockServer::start().await;
    mount(&server, "POST", 201, "").await;
    let yaml = EVENTS.replace("name: { type: string }", "len: { type: duration }");
    let events = build(&server, &yaml).unwrap();
    let len = |v: CborValue| Record::from_iter([("len".to_string(), v)]);
    let given = duration(&TimeDelta::minutes(165));

    for (value, body, kept) in [
        (given.clone(), json!("PT2H45M"), given.clone()),
        (CborValue::from("02:45:00"), json!("PT2H45M"), given),
        (CborValue::from(""), json!(null), CborValue::Null),
    ] {
        let inserted = events.insert_value("1", &len(value)).await.unwrap();
        assert_eq!(inserted, Inserted::Created(len(kept)));
        let sent = server.received_requests().await.unwrap().pop().unwrap();
        let sent: serde_json::Value = sent.body_json().unwrap();
        assert_eq!(sent, json!({ "len": body }));
    }

    let sent = requests(&server).await;
    let row = len(CborValue::from(90));
    for refused in [
        events.insert_value("1", &row).await.unwrap_err(),
        events.insert_return_id_value(&row).await.unwrap_err(),
    ] {
        let refused = refused.to_string();
        assert!(
            refused.contains("`len`") && refused.contains("90"),
            "{refused}"
        );
    }
    assert_eq!(requests(&server).await, sent);
}

#[tokio::test]
async fn rest_insert_accepts_only_listed_statuses() {
    let yaml = "
name: events
api:
  insert: { accept: [204] }
columns:
  name: { type: string }
";
    let server = MockServer::start().await;
    mount(&server, "POST", 204, "").await;
    let events = build(&server, yaml).unwrap();
    events.insert_return_id_value(&record("x")).await.unwrap();

    let server = MockServer::start().await;
    mount(&server, "POST", 200, "").await;
    let events = build(&server, yaml).unwrap();
    let err = events
        .insert_return_id_value(&record("x"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("200"), "{err}");

    // A non-2xx status the table lists counts as success: a duplicate that
    // the API answers 409 is already stored.
    let server = MockServer::start().await;
    mount(&server, "POST", 409, "").await;
    let events = build(&server, &yaml.replace("[204]", "[200, 409]")).unwrap();
    events.insert_return_id_value(&record("x")).await.unwrap();
}

#[tokio::test]
async fn rest_insert_202_reports_accepted() {
    let server = MockServer::start().await;
    mount(&server, "POST", 202, "").await;
    let events = build(&server, EVENTS).unwrap();
    let inserted = events.insert_value("1", &record("x")).await.unwrap();
    assert_eq!(inserted, Inserted::Accepted);

    let server = MockServer::start().await;
    mount(&server, "POST", 201, "").await;
    let events = build(&server, EVENTS).unwrap();
    let inserted = events.insert_value("1", &record("x")).await.unwrap();
    assert_eq!(inserted, Inserted::Created(record("x")));
}

/// Keeps the inner shell reachable, so a test can call `insert(None, ..)`,
/// which no `Vista` method returns the outcome of.
#[derive(Clone)]
struct Grab {
    inner: Box<dyn TableShell>,
}

vantage_vista::forward_table_shell!(Grab, inner, {});

fn shell_of(vista: Vista) -> Box<dyn TableShell> {
    let slot = Arc::new(Mutex::new(None));
    let kept = slot.clone();
    let _ = vista.map_shell(move |inner| {
        *kept.lock().unwrap() = Some(inner.clone());
        Grab { inner }
    });
    slot.lock().unwrap().take().unwrap()
}

#[tokio::test]
async fn rest_vista_insert_without_id_on_a_batching_target_is_accepted() {
    let yaml = EVENTS.replace("{ method: POST }", "{ batch: 10 }");
    let server = MockServer::start().await;
    mount(&server, "POST", 200, "").await;
    let shell = shell_of(build(&server, &yaml).unwrap());
    let (id, inserted) = shell.insert(None, &record("x")).await.unwrap();
    assert_eq!((id.as_str(), inserted), ("", Inserted::Accepted));

    let server = MockServer::start().await;
    mount(&server, "POST", 202, "").await;
    let shell = shell_of(build(&server, EVENTS).unwrap());
    let (_, inserted) = shell.insert(None, &record("x")).await.unwrap();
    assert_eq!(inserted, Inserted::Accepted);
}

/// `Unavailable` is the kind callers retry, so only a table that declared a
/// repeat safe reports it (see `retries_stop_after_five_attempts`).
#[tokio::test]
async fn rest_insert_failure_is_not_unavailable_without_a_safe_repeat() {
    let server = MockServer::start().await;
    mount(&server, "POST", 503, "").await;
    let events = build(&server, EVENTS).unwrap();
    let err = events.insert_value("1", &record("x")).await.unwrap_err();
    assert!(!err.is_unavailable(), "{err}");
    assert!(err.to_string().contains("503"), "{err}");

    let server = MockServer::start().await;
    mount(&server, "POST", 400, "").await;
    let events = build(&server, EVENTS).unwrap();
    let err = events.insert_value("1", &record("x")).await.unwrap_err();
    assert!(!err.is_unavailable(), "{err}");
}

/// An insert-only table whose API refuses connections (nothing listens on
/// the discard port).
fn closed(yaml: &str) -> Vista {
    let spec: RestApiVistaSpec = serde_yaml_ng::from_str(yaml).unwrap();
    let api = RestApi::builder("http://127.0.0.1:9")
        .http_client(test_client())
        .build();
    RestApiVistaFactory::new(api).build_from_spec(spec).unwrap()
}

#[tokio::test]
async fn non_idempotent_insert_fails_on_first_transport_error() {
    // Written as a Dio writes: `Essential`, someone waits on it.
    let events = closed(&EVENTS.replace("{ method: POST }", "{ idempotent: false }"));
    let row = record("x");
    let insert = Priority::Essential.scope(events.insert_value("1", &row));
    let err = tokio::time::timeout(Duration::from_secs(1), insert)
        .await
        .expect("a non-idempotent insert must not retry a transport error")
        .unwrap_err();
    // Not `Unavailable`: that is the kind callers retry.
    assert!(!err.is_unavailable(), "{err}");
    assert!(err.to_string().contains("not retried"), "{err}");
}

#[tokio::test]
async fn idempotent_insert_still_retries() {
    let events = closed(&EVENTS.replace("{ method: POST }", "{ idempotent: true }"));
    let row = record("x");
    let insert = Priority::Essential.scope(events.insert_value("1", &row));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), insert)
            .await
            .is_err(),
        "an idempotent insert keeps retrying a transport error"
    );
}

#[tokio::test]
async fn rest_insert_only_table_lists_nothing() {
    let yaml = "
name: events
api:
  read: false
  insert: {}
columns:
  name: { type: string }
";
    let server = MockServer::start().await;
    mount(&server, "GET", 200, "[]").await;
    let events = build(&server, yaml).unwrap();

    let caps = events.capabilities();
    assert!(caps.has(Capability::Insert));
    assert!(!caps.has(Capability::Traverse));
    assert!(!caps.has(Capability::Window));
    assert!(events.list_values().await.is_err());
    assert!(events.get_value("1").await.is_err());
    assert!(events.fetch_window(0, 10).await.is_err());
    assert!(events.count().await.is_err());
    assert_eq!(requests(&server).await, 0);
}

#[tokio::test]
async fn rest_insert_method_other_than_post_is_a_load_error() {
    let yaml = "
name: events
api:
  insert: { method: PUT }
columns:
  name: { type: string }
";
    let server = MockServer::start().await;
    let Err(err) = build(&server, yaml) else {
        panic!("PUT must not build");
    };
    assert!(
        err.to_string().contains("api.insert.method must be POST"),
        "{err}"
    );
}
