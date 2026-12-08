//! `insert` on a topic table produces one JSON message, checked against the
//! declared columns.

mod common;

use ciborium::Value as CborValue;
use vantage_dataset::traits::WritableValueSet as _;
use vantage_kafka::{Kafka, SubscribeOptions};
use vantage_types::Record;

fn record(fields: &[(&str, &str)]) -> Record<CborValue> {
    fields
        .iter()
        .map(|(k, v)| (k.to_string(), CborValue::Text(v.to_string())))
        .collect()
}

#[tokio::test]
async fn insert_produces_one_json_message() {
    let Some(kafka) = common::kafka("insert_produces_one_json_message") else {
        return;
    };
    let topic = common::unique("produce");
    kafka.create_topic(&topic, 1).await.unwrap();
    let events = common::events(&kafka, &topic);
    let mut message = record(&[("id", "e-1"), ("kind", "image.uploaded")]);
    message.insert(
        "headers".into(),
        CborValue::Map(vec![(
            CborValue::Text("ce_id".into()),
            CborValue::Text("evt-1".into()),
        )]),
    );
    events.insert_value("k-1", &message).await.unwrap();

    let mut subscription = kafka
        .topic(&topic, vec!["id".into(), "kind".into()])
        .subscribe("reader", SubscribeOptions::default())
        .await
        .unwrap();
    let delivery = common::next(&mut subscription, 4).await;
    delivery.ack.ack();
    let row = delivery.row.unwrap();
    assert_eq!(delivery.id, format!("{topic}/0/0"));
    assert_eq!(row["kind"], CborValue::Text("image.uploaded".into()));
    assert_eq!(row["key"], CborValue::Text("k-1".into()));
    assert_eq!(
        row["payload"],
        CborValue::Map(vec![
            (CborValue::Text("id".into()), CborValue::Text("e-1".into())),
            (
                CborValue::Text("kind".into()),
                CborValue::Text("image.uploaded".into())
            ),
        ]),
        "the message is the declared columns and nothing else"
    );
    assert_eq!(vantage_kafka::event_key(&delivery.id, &row), "evt-1");
}

/// Refused before anything is sent, so it needs no broker.
#[tokio::test]
async fn insert_refuses_a_payload_missing_a_declared_column() {
    let kafka = Kafka::new(common::URL, "tests").unwrap();
    let events = common::events(&kafka, "never-sent");

    let err = events
        .insert_value("k-1", &record(&[("id", "e-1")]))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("missing column `kind`"), "{err}");

    let err = events
        .insert_value(
            "k-1",
            &record(&[("id", "e-1"), ("kind", "x"), ("colour", "red")]),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("`colour` isn't a column"), "{err}");
}
