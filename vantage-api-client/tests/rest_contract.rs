//! `vantage_vista::contract` over a REST API served by wiremock: a paging,
//! orderable `client` / `order` pair that reference each other.

mod support;

use std::sync::Arc;

use async_trait::async_trait;
use chrono::TimeDelta;
use ciborium::Value as CborValue;
use serde_json::{Value, json};
use support::durations::{Tasks, filtered, length, sort};
use vantage_api_client::{
    FilterStrategy, OrderingParams, PaginationParams, ResponseShape, RestApi, RestApiVistaFactory,
};
use vantage_core::{Result, error};
use vantage_vista::contract::{self, DurationFixture, Foreign, Stored, TxFixture, TxTables};
use vantage_vista::{Capability, Vista};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const CLIENT: &str = r#"
name: client
columns:
  id: { type: string, flags: [id] }
  name: { type: string, flags: [title] }
references:
  orders:
    table: order
    kind: has_many
    foreign_key: client_id
"#;

const ORDER: &str = r#"
name: order
columns:
  id: { type: string, flags: [id] }
  client_id: { type: string }
  item: { type: string, flags: [title] }
"#;

fn page(rows: Value) -> ResponseTemplate {
    let count = rows.as_array().map_or(0, Vec::len);
    ResponseTemplate::new(200).set_body_json(json!({ "count": count, "results": rows }))
}

/// Clients `c1`, `c2`; orders `o1`, `o2` (c1) and `o3` (c2). A request for
/// `client_id=c1` gets c1's orders only, and `ordering=-id` reverses a list.
async fn serve() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/order"))
        .and(query_param("ordering", "-id"))
        .respond_with(page(json!([
            { "id": "o3", "client_id": "c2", "item": "flux capacitor" },
            { "id": "o2", "client_id": "c1", "item": "almanac" },
            { "id": "o1", "client_id": "c1", "item": "skateboard" }
        ])))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/client"))
        .and(query_param("ordering", "-id"))
        .respond_with(page(json!([
            { "id": "c2", "name": "Doc" },
            { "id": "c1", "name": "Marty" }
        ])))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/order"))
        .and(query_param("client_id", "c1"))
        .respond_with(page(json!([
            { "id": "o1", "client_id": "c1", "item": "skateboard" },
            { "id": "o2", "client_id": "c1", "item": "almanac" }
        ])))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/order"))
        .respond_with(paged(json!([
            { "id": "o1", "client_id": "c1", "item": "skateboard" },
            { "id": "o2", "client_id": "c1", "item": "almanac" },
            { "id": "o3", "client_id": "c2", "item": "flux capacitor" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/client"))
        .respond_with(paged(json!([
            { "id": "c1", "name": "Marty" },
            { "id": "c2", "name": "Doc" }
        ])))
        .mount(&server)
        .await;
    server
}

/// A paging server over `rows`: `offset`/`limit` slice them, and `count` is
/// always the whole set's.
fn paged(rows: Value) -> impl Fn(&Request) -> ResponseTemplate {
    move |request: &Request| {
        let rows = rows.as_array().expect("rows are an array");
        let param = |name: &str| {
            request
                .url
                .query_pairs()
                .find(|(key, _)| key == name)
                .and_then(|(_, value)| value.parse::<usize>().ok())
        };
        let offset = param("offset").unwrap_or(0).min(rows.len());
        let limit = param("limit").unwrap_or(rows.len());
        let window: Vec<&Value> = rows.iter().skip(offset).take(limit).collect();
        ResponseTemplate::new(200).set_body_json(json!({ "count": rows.len(), "results": window }))
    }
}

fn factory(server: &MockServer) -> RestApiVistaFactory {
    let api = RestApi::builder(server.uri())
        .response_shape(ResponseShape::Wrapped {
            array_key: "results".into(),
        })
        .total_key("count")
        .pagination_params(PaginationParams::skip_limit("offset", "limit"))
        .ordering(OrderingParams::new("ordering", "-"))
        .http_client(support::test_client())
        .build();
    let mut factory = RestApiVistaFactory::new(api);
    factory.register_yaml(CLIENT).unwrap();
    factory.register_yaml(ORDER).unwrap();
    factory
}

#[tokio::test]
async fn rest_contract_advertised() {
    let server = serve().await;
    let factory = factory(&server);
    contract::check_advertised(&factory.build("client").unwrap()).await;
    contract::check_advertised(&factory.build("order").unwrap()).await;
}

#[tokio::test]
async fn rest_contract_clone() {
    let server = serve().await;
    let orders = factory(&server).build("order").unwrap();
    contract::check_clone(&orders, "client_id", CborValue::Text("c1".into())).await;
}

/// Tasks read from an API that filters, sorts and pages by length, or, when `filters_here`, from
/// one that only lists.
struct Durations {
    server: MockServer,
    tasks: Arc<Tasks>,
    filters_here: bool,
}

impl Durations {
    async fn new(filters_here: bool) -> Self {
        let server = MockServer::start().await;
        let tasks = Arc::new(Tasks::default());
        let held = tasks.clone();
        Mock::given(method("GET"))
            .and(path("/task"))
            .respond_with(move |request: &Request| {
                let mut rows = held.rows();
                for (key, value) in request.url.query_pairs() {
                    match (key.as_ref(), value.as_ref()) {
                        ("len", len) => match filtered(len) {
                            Ok(len) => rows.retain(|r| length(&r["len"]) == Some(len)),
                            Err(e) => return ResponseTemplate::new(400).set_body_string(e),
                        },
                        ("ordering", "len") => sort(&mut rows, false),
                        ("ordering", "-len") => sort(&mut rows, true),
                        _ => {}
                    }
                }
                paged(json!(rows))(request)
            })
            .mount(&server)
            .await;
        Self {
            server,
            tasks,
            filters_here,
        }
    }
}

#[async_trait]
impl DurationFixture for Durations {
    async fn fresh(&self) -> Vista {
        self.tasks.clear();
        let mut api = RestApi::builder(self.server.uri())
            .response_shape(ResponseShape::Wrapped {
                array_key: "results".into(),
            })
            .http_client(support::test_client());
        api = if self.filters_here {
            api.no_pagination().filter_strategy(FilterStrategy::Client)
        } else {
            api.total_key("count")
                .pagination_params(PaginationParams::skip_limit("offset", "limit"))
                .ordering(OrderingParams::new("ordering", "-"))
        };
        let mut factory = RestApiVistaFactory::new(api.build());
        factory
            .register_yaml(
                "
name: task
columns:
  id: { type: string, flags: [id] }
  len: { type: duration }
",
            )
            .unwrap();
        factory.build("task").unwrap()
    }

    fn smallest(&self) -> TimeDelta {
        TimeDelta::nanoseconds(1)
    }

    fn largest(&self) -> TimeDelta {
        TimeDelta::MAX
    }

    async fn stored(&self, _vista: &Vista, _id: &str) -> Result<Stored> {
        Err(error!("the API takes no writes"))
    }

    async fn seed_foreign(&self, _vista: &Vista) -> Result<Vec<Foreign>> {
        Ok(self.tasks.seed())
    }

    async fn seed_unreadable(&self, _vista: &Vista) -> Result<Option<String>> {
        Ok(Some(self.tasks.seed_number()))
    }

    /// The driver refuses every aggregate as `Unsupported`.
    async fn total(&self, _vista: &Vista, _op: &str) -> Result<Option<CborValue>> {
        Ok(None)
    }
}

#[tokio::test]
async fn rest_durations_contract() {
    let api = Durations::new(false).await;
    let vista = api.fresh().await;
    for can in [Capability::Order, Capability::Window] {
        assert!(vista.capabilities().has(can), "{can:?}");
    }
    contract::check_durations(&api).await;
}

#[tokio::test]
async fn rest_durations_contract_filtering_here() {
    contract::check_durations(&Durations::new(true).await).await;
}

/// A REST API has no transactions, and the backend takes no writes.
struct Api(MockServer);

#[async_trait]
impl TxFixture for Api {
    async fn fresh(&self) -> TxTables {
        let factory = factory(&self.0);
        TxTables::new(
            factory.build("client").unwrap(),
            factory.build("order").unwrap(),
        )
    }

    async fn fresh_pool_of_one(&self) -> TxTables {
        self.fresh().await
    }

    fn detects_deadlocks(&self) -> bool {
        false
    }

    fn supports_transactions(&self) -> bool {
        false
    }
}

/// Without transactions both contracts run the same direct writes, so one
/// test checks both.
#[tokio::test]
async fn rest_transactions_and_atomic_hold_the_contract() {
    let api = Api(serve().await);
    contract::check_transactions(&api).await;
    #[cfg(feature = "rhai")]
    contract::check_atomic_rhai(&api).await;
}
