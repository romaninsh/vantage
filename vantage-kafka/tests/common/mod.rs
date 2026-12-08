//! The broker from `docker-compose.yml`, when `VANTAGE_KAFKA_TESTS=1`.

#![allow(dead_code)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vantage_kafka::{Delivery, Kafka, KafkaVistaFactory, Subscription};
use vantage_vista::{Vista, VistaFactory};

pub const URL: &str = "kafka://localhost:19092";

/// The test broker, or `None` (and a "skipped" line) without
/// `VANTAGE_KAFKA_TESTS=1`.
pub fn kafka(test: &str) -> Option<Kafka> {
    if std::env::var("VANTAGE_KAFKA_TESTS").as_deref() != Ok("1") {
        println!("{test}: skipped (set VANTAGE_KAFKA_TESTS=1 with the compose Kafka up)");
        return None;
    }
    Some(Kafka::new(URL, unique("tests")).unwrap())
}

/// `prefix` made unique to this run and this call, for topics and groups:
/// the tests run at once, often within one tick of the clock.
pub fn unique(prefix: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{prefix}-{nanos}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Table `events` over `topic`, declaring `id` and `kind`.
pub fn events(kafka: &Kafka, topic: &str) -> Vista {
    let yaml = format!(
        "name: events\nkafka: {{ topic: {topic} }}\ncolumns:\n  id: {{ type: string }}\n  kind: {{ type: string }}\n"
    );
    KafkaVistaFactory::new(kafka.clone())
        .from_yaml(&yaml)
        .unwrap()
}

/// The next delivery within `secs`, failing the test without one.
pub async fn next(subscription: &mut Subscription, secs: u64) -> Delivery {
    tokio::time::timeout(Duration::from_secs(secs), subscription.next())
        .await
        .expect("no delivery in time")
        .expect("the subscription ended")
        .expect("the subscription failed")
}
