//! Shell behaviour that needs no cluster: schema, narrowing refusals and
//! relation targets. The client points at an unroutable address, or at a
//! loopback stub where a test needs rows.

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use vantage_dataset::prelude::ReadableValueSet;
use vantage_kubernetes::KubernetesCluster;
use vantage_kubernetes::models::Factory;
use vantage_kubernetes::models::core::pods;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;
use vantage_types::temporal::duration;
use vantage_vista::{FilterOp, SortDirection, Vista};

fn cluster_at(url: &str) -> KubernetesCluster {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = kube::Config::new(url.parse().unwrap());
    KubernetesCluster::new(kube::Client::try_from(config).unwrap())
}

fn offline_cluster() -> KubernetesCluster {
    cluster_at("http://127.0.0.1:9")
}

/// Namespaces whose phase is declared a duration, one for each of `phases`,
/// from an API server on 127.0.0.1.
async fn timed_namespaces(phases: &[&str]) -> Vista {
    let items: Vec<_> = phases
        .iter()
        .enumerate()
        .map(|(i, phase)| json!({ "metadata": { "name": format!("n{i}") }, "status": { "phase": phase } }))
        .collect();
    let body = json!({ "kind": "NamespaceList", "items": items }).to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = reader.get_mut().write_all(reply.as_bytes()).await;
        }
    });
    let cluster = cluster_at(&url);
    let table = Table::<_, EmptyEntity>::new("api/v1/namespaces", cluster.clone())
        .with_id_column("name")
        .with_column_of::<TimeDelta>("phase");
    cluster.vista_factory().from_table(table).unwrap()
}

/// No resource the driver projects has a `metav1.Duration` field, so the
/// shared contract, which reads a column `len`, has no table to run over.
#[tokio::test]
async fn a_declared_duration_reads_and_compares_by_length() {
    let vista = timed_namespaces(&["1h30m0s", "2m0s", "1.5s", "250µs", ""]).await;
    let lengths = [
        duration(&TimeDelta::minutes(90)),
        duration(&TimeDelta::minutes(2)),
        duration(&TimeDelta::milliseconds(1500)),
        duration(&TimeDelta::microseconds(250)),
        CborValue::Null,
    ];
    let rows = vista.list_values().await.unwrap();
    for (row, length) in rows.values().zip(&lengths) {
        assert_eq!(&row["phase"], length);
    }
    let one = vista.get_value("n0").await.unwrap().unwrap();
    assert_eq!(one["phase"], lengths[0]);

    let sorted = vista
        .clone()
        .with_order("phase", SortDirection::Ascending)
        .unwrap();
    let sorted = sorted.list_values().await.unwrap();
    let ids: Vec<&str> = sorted.keys().map(String::as_str).collect();
    assert_eq!(ids, ["n3", "n2", "n1", "n0", "n4"]);

    let equal = |value: CborValue| {
        vista
            .clone()
            .with_condition("phase", FilterOp::Eq, value)
            .unwrap()
    };
    let found = equal("PT90M".into()).list_values().await.unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), ["n0"]);
    for none in [CborValue::Null, "".into()] {
        let found = equal(none).list_values().await.unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), ["n4"]);
    }
    let refused = equal(90.into()).list_values().await.unwrap_err();
    assert!(refused.to_string().contains("`phase`: `90`"), "{refused}");
    assert!(refused.is_invalid_value(), "{refused}");

    let unreadable = timed_namespaces(&["Active"]).await;
    let refused = unreadable.list_values().await.unwrap_err();
    assert!(
        refused.to_string().contains("`phase`: `Active`"),
        "{refused}"
    );
    assert!(!refused.is_invalid_value(), "{refused}");
}

fn pods_vista(cluster: &KubernetesCluster) -> Vista {
    cluster
        .vista_factory()
        .from_table(pods::pods_table(cluster.clone()))
        .unwrap()
}

#[tokio::test]
async fn conditions_need_a_declared_column_and_equality() {
    let cluster = offline_cluster();
    let mut vista = pods_vista(&cluster);

    let op = vista
        .add_condition("restarts", FilterOp::Gt, 1_i64)
        .unwrap_err();
    assert!(op.is_unsupported(), "{op:?}");
    let unknown = vista
        .add_condition("colour", FilterOp::Eq, "red")
        .unwrap_err();
    assert!(!unknown.is_unsupported(), "{unknown:?}");
    // A path into a declared column is refused, for the caller to evaluate.
    let path = vista
        .add_condition("namespace.part", FilterOp::Eq, "demo")
        .unwrap_err();
    assert!(path.is_unimplemented(), "{path:?}");
    assert!(vista.query().is_empty());

    let narrowed = vista
        .clone()
        .with_condition("namespace", FilterOp::Eq, "demo")
        .unwrap()
        .with_search("web")
        .unwrap();
    assert!(narrowed.is_narrowed());
    assert!(
        !vista.is_narrowed(),
        "narrowing a clone leaves the original"
    );
    let note = narrowed.preview().note.unwrap();
    assert!(
        note.contains("namespace") && note.contains("\"web\""),
        "{note}"
    );
}

#[tokio::test]
async fn an_unknown_order_column_is_an_error() {
    let cluster = offline_cluster();
    let err = pods_vista(&cluster)
        .with_order("colour", vantage_vista::SortDirection::Ascending)
        .unwrap_err();
    assert!(!err.is_unsupported(), "{err:?}");
}

/// Every relation names its target by the target's table name. Joins are
/// strict, so the target must declare the column its join key constrains.
/// Building a target issues no request.
#[tokio::test]
async fn relation_targets_are_named_and_declare_their_join_columns() {
    let factory = Factory::new(offline_cluster());
    for name in Factory::known_names() {
        let (vista, _) = factory
            .for_name(name)
            .unwrap_or_else(|| panic!("{name} must build"));
        for reference in vista.references().values() {
            let target = vista.get_ref(&reference.name, None).unwrap();
            assert_eq!(reference.target, target.name(), "{name}:{}", reference.name);
            for key in &reference.keys {
                let column = key.target_column(&target).unwrap();
                assert!(
                    target.column(column).is_some(),
                    "{name}:{} target `{}` lacks join column `{column}`",
                    reference.name,
                    target.name()
                );
            }
        }
    }
}
