//! Consuming through a share group: each delivery is held until it is acked
//! or released, and a released one comes back with its count raised.

mod common;

use std::time::Duration;

use ciborium::Value as CborValue;
use vantage_dataset::traits::WritableValueSet as _;
use vantage_kafka::SubscribeOptions;

fn id_of(delivery: &vantage_kafka::Delivery) -> CborValue {
    delivery.row.as_ref().unwrap()["id"].clone()
}

#[tokio::test]
async fn a_released_message_comes_back_and_an_acked_one_does_not() {
    let Some(kafka) = common::kafka("a_released_message_comes_back_and_an_acked_one_does_not")
    else {
        return;
    };
    let topic = common::unique("consume");
    kafka.create_topic(&topic, 1).await.unwrap();
    let events = common::events(&kafka, &topic);
    for id in ["m1", "m2"] {
        let record = [("id", id), ("kind", "a")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), CborValue::Text(v.to_string())))
            .collect();
        events.insert_value(id, &record).await.unwrap();
    }
    let mut subscription = kafka
        .topic(&topic, vec!["id".into(), "kind".into()])
        .subscribe("worker", SubscribeOptions::default())
        .await
        .unwrap();

    let first = common::next(&mut subscription, 4).await;
    assert_eq!((id_of(&first), first.delivery_count), ("m1".into(), 1));
    first.ack.release();

    let again = common::next(&mut subscription, 2).await;
    assert_eq!((id_of(&again), again.delivery_count), ("m1".into(), 2));
    again.ack.ack();
    // Dropped unanswered, a delivery goes back to the group.
    drop(common::next(&mut subscription, 2).await);
    let second = common::next(&mut subscription, 2).await;
    assert_eq!((id_of(&second), second.delivery_count), ("m2".into(), 2));
    second.ack.ack();

    let nothing = tokio::time::timeout(Duration::from_millis(500), subscription.next()).await;
    assert!(nothing.is_err(), "acked messages don't come back");
}
