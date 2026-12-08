//! [`Kafka`]: a broker and a share-group prefix; [`Topic`]: one topic of it
//! with the columns its messages declare.

use std::sync::Arc;

use bytes::Bytes;
use ciborium::Value as CborValue;
use kafkit_client::{
    AdminConfig, AlterConfigOp, ConfigResource, ConsumerConfig, KafkaAdmin, KafkaProducer,
    NewTopic, ProduceRecord, ProducerConfig,
};
use tokio::sync::OnceCell;
use vantage_core::{Result, error};
use vantage_types::Record;

use crate::consume::{SubscribeOptions, Subscription};
use crate::decode::BUILT_IN_COLUMNS;
use crate::produce::Message;

/// A Kafka datasource: where the brokers are and the prefix of its share
/// groups. Connects on first use; clones share the producer.
#[derive(Clone)]
pub struct Kafka {
    url: String,
    group: String,
    servers: Vec<String>,
    producer: Arc<OnceCell<KafkaProducer>>,
}

impl Kafka {
    /// `url` is `kafka://host:port` (or `host:port`), several brokers
    /// separated by commas. `group` prefixes every share group.
    pub fn new(url: impl Into<String>, group: impl Into<String>) -> Result<Self> {
        let url = url.into();
        let group = group.into();
        let servers: Vec<String> = url
            .trim_start_matches("kafka://")
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if servers.is_empty() || servers.iter().any(|s| !s.contains(':')) {
            return Err(error!(
                "a kafka url is `kafka://host:port`",
                url = url.clone()
            ));
        }
        if group.is_empty() {
            return Err(error!("a kafka datasource needs a `group`", url = url));
        }
        Ok(Self {
            url,
            group,
            servers,
            producer: Arc::new(OnceCell::new()),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn group(&self) -> &str {
        &self.group
    }

    /// The share group consumer `name` reads with: `<group>.<name>`.
    pub fn share_group(&self, name: &str) -> String {
        format!("{}.{name}", self.group)
    }

    /// Topic `name`, whose table declares `columns`. A built-in column
    /// declared there (to type or flag it) is the message's own, not a
    /// field of its JSON, except `payload`.
    pub fn topic(&self, name: impl Into<String>, columns: Vec<String>) -> Topic {
        let columns = columns
            .into_iter()
            .filter(|c| c == "payload" || !BUILT_IN_COLUMNS.contains(&c.as_str()))
            .collect();
        Topic {
            kafka: self.clone(),
            name: name.into(),
            columns,
        }
    }

    /// Create `topic` with `partitions`; one that exists is left as it is.
    pub async fn create_topic(&self, topic: &str, partitions: i32) -> Result<()> {
        let admin = self.admin().await?;
        match admin
            .create_topics([NewTopic::new(topic, partitions, 1)])
            .await
        {
            Ok(()) => Ok(()),
            Err(e) if e.to_string().contains("TopicAlreadyExists") => Ok(()),
            Err(e) => Err(error!(format!(
                "kafka: creating topic `{topic}` failed: {e}"
            ))),
        }
    }

    /// A new share group starts at the latest offset, skipping every message
    /// sent before its first member joined; a workflow wants those too.
    pub(crate) async fn read_from_earliest(&self, share_group: &str) -> Result<()> {
        self.admin()
            .await?
            .incremental_alter_configs([(
                ConfigResource::group(share_group),
                vec![AlterConfigOp::set("share.auto.offset.reset", "earliest")],
            )])
            .await
            .map_err(|e| {
                error!(format!(
                    "kafka: share group `{share_group}` can't be set to read from the start: {e}"
                ))
                .mark_unavailable()
            })
    }

    async fn admin(&self) -> Result<KafkaAdmin> {
        let mut config = AdminConfig::new(self.servers[0].clone());
        config = config.with_bootstrap_servers(self.servers.clone());
        KafkaAdmin::connect(config)
            .await
            .map_err(|e| self.unreachable(e))
    }

    pub(crate) fn consumer_config(&self, share_group: &str) -> ConsumerConfig {
        ConsumerConfig::new(self.servers[0].clone(), share_group)
            .with_bootstrap_servers(self.servers.clone())
    }

    async fn producer(&self) -> Result<&KafkaProducer> {
        self.producer
            .get_or_try_init(|| async {
                let config = ProducerConfig::new(self.servers[0].clone())
                    .with_bootstrap_servers(self.servers.clone());
                KafkaProducer::connect(config)
                    .await
                    .map_err(|e| self.unreachable(e))
            })
            .await
    }

    pub(crate) fn unreachable(&self, e: impl std::fmt::Display) -> vantage_core::VantageError {
        error!(format!("kafka at `{}` isn't reachable: {e}", self.url)).mark_unavailable()
    }
}

/// One topic of a [`Kafka`] datasource and the columns its messages declare.
#[derive(Clone)]
pub struct Topic {
    kafka: Kafka,
    name: String,
    columns: Vec<String>,
}

impl Topic {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kafka(&self) -> &Kafka {
        &self.kafka
    }

    /// The declared columns, read from each message's JSON object.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Send `record` as one message: the declared columns as a JSON object,
    /// with `key` and `headers` as the message's own. A declared column
    /// missing from `record`, or a field it doesn't declare, is refused.
    /// Returns the message's id, `<topic>/<partition>/<offset>`.
    pub async fn produce(&self, key: Option<&str>, record: &Record<CborValue>) -> Result<String> {
        let message = Message::from_record(&self.name, &self.columns, key, record)?;
        let mut out = ProduceRecord::new(
            self.name.clone(),
            None::<i32>,
            Bytes::from(message.value.to_string()),
        )
        .with_headers(message.headers);
        if let Some(key) = message.key {
            out = out.with_key(Bytes::from(key));
        }
        let ack = self.kafka.producer().await?.send(out).await.map_err(|e| {
            error!(format!("kafka: sending to `{}` failed: {e}", self.name)).mark_unavailable()
        })?;
        Ok(format!("{}/{}/{}", self.name, ack.partition, ack.offset))
    }

    /// Consume the topic through share group `<group>.<consumer>`, set to
    /// read from the start before joining. Each [`Delivery`](crate::Delivery)
    /// is held until it is acked or released.
    pub async fn subscribe(
        &self,
        consumer: &str,
        options: SubscribeOptions,
    ) -> Result<Subscription> {
        let share_group = self.kafka.share_group(consumer);
        self.kafka.read_from_earliest(&share_group).await?;
        Subscription::start(self.clone(), share_group, options).await
    }
}
