//! `insert` on a topic table produces one JSON message, checked against the
//! declared columns.

mod common;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_dataset::traits::{InsertableValueSet as _, WritableValueSet as _};
use vantage_kafka::{Kafka, KafkaVistaFactory, SubscribeOptions};
use vantage_types::Record;
use vantage_types::temporal::duration;
use vantage_vista::{FilterOp, VistaFactory as _};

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

/// ISO 8601 in the payload, and the same text without quotes as the key and in
/// a header.
#[tokio::test]
async fn a_duration_is_sent_as_iso() {
    let Some(kafka) = common::kafka("a_duration_is_sent_as_iso") else {
        return;
    };
    let topic = common::unique("durations");
    kafka.create_topic(&topic, 1).await.unwrap();
    let runs = KafkaVistaFactory::new(kafka.clone())
        .from_yaml(&format!(
            "name: runs\nkafka: {{ topic: {topic} }}\ncolumns:\n  took: {{ type: duration }}\n"
        ))
        .unwrap();
    let length = duration(&TimeDelta::minutes(165));
    let message = Record::from_iter([
        ("took".to_string(), length.clone()),
        ("key".to_string(), length.clone()),
        (
            "headers".to_string(),
            CborValue::Map(vec![("took".into(), length)]),
        ),
    ]);
    runs.insert_return_id_value(&message).await.unwrap();

    let mut subscription = kafka
        .topic(&topic, vec!["took".into()])
        .subscribe("reader", SubscribeOptions::default())
        .await
        .unwrap();
    let delivery = common::next(&mut subscription, 4).await;
    delivery.ack.ack();
    let row = delivery.row.unwrap();
    let iso = CborValue::from("PT2H45M");
    let took = CborValue::Map(vec![("took".into(), iso.clone())]);
    assert_eq!(row["payload"], took);
    assert_eq!(row["key"], iso);
    assert_eq!(row["headers"], took);
}

/// A topic lists nothing, so the duration contract can't run. Refused before
/// anything is sent, so it needs no broker.
#[tokio::test]
async fn a_duration_column_takes_only_a_length() {
    let kafka = Kafka::new(common::URL, "tests").unwrap();
    let runs = KafkaVistaFactory::new(kafka)
        .from_yaml(
            "name: runs\nkafka: { topic: never-sent }\ncolumns:\n  took: { type: duration }\n",
        )
        .unwrap();
    let took = |v: CborValue| Record::from_iter([("took".to_string(), v)]);
    for (value, shown) in [(CborValue::from(90), "90"), ("soon".into(), "soon")] {
        let inserted = runs.insert_value("k-1", &took(value.clone())).await;
        let narrowed = runs.clone().with_condition("took", FilterOp::Eq, value);
        for err in [inserted.unwrap_err(), narrowed.unwrap_err()] {
            let err = err.to_string();
            assert!(err.contains("`took`") && err.contains(shown), "{err}");
        }
    }
    let hour = duration(&TimeDelta::hours(1));
    for (given, compared) in [("60m", hour), ("", CborValue::Null)] {
        let narrowed = runs.clone().with_condition("took", FilterOp::Eq, given);
        let preview = narrowed.unwrap().preview().query.unwrap();
        assert!(preview.contains(&format!("{compared:?}")), "{preview}");
    }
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
