//! [`KafkaShell`]: a topic behind a [`Vista`](vantage_vista::Vista). It produces and consumes; it
//! has nothing to list, since a topic is read message by message. Its
//! conditions are kept and evaluated in memory on each consumed message.

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, VantageError, error};
use vantage_dataset::Inserted;
use vantage_types::Record;
use vantage_vista::{
    Condition, Page, Preview, TableShell, Transaction, VistaCapabilities, VistaChange,
    VistaChangeStream, VistaMetadata, condition_column_error, direct,
};

use crate::consume::SubscribeOptions;
use crate::source::Topic;
use crate::vista::durations;

type Rec = Record<CborValue>;

/// The consumer a table's `watch()` reads as: share group
/// `<group>.watch`. No workflow may take the name.
pub const WATCH_CONSUMER: &str = "watch";

#[derive(Clone)]
pub(crate) struct KafkaShell {
    topic: Topic,
    metadata: VistaMetadata,
    capabilities: VistaCapabilities,
    conditions: Vec<Condition>,
}

impl KafkaShell {
    pub(crate) fn new(
        topic: Topic,
        metadata: VistaMetadata,
        capabilities: VistaCapabilities,
    ) -> Self {
        Self {
            topic,
            metadata,
            capabilities,
            conditions: Vec::new(),
        }
    }

    fn unreadable<T>(&self) -> Result<T> {
        Err(error!(
            "a kafka topic can't be read as a set; a workflow consumes it message by message",
            topic = self.topic.name().to_string()
        )
        .mark_unsupported())
    }
}

#[async_trait]
impl TableShell for KafkaShell {
    fn metadata(&self) -> &VistaMetadata {
        &self.metadata
    }

    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }

    fn driver_name(&self) -> &'static str {
        "kafka"
    }

    fn preview(&self) -> Preview {
        let mut query = format!("consume {}", self.topic.name());
        if !self.conditions.is_empty() {
            let parts: Vec<String> = self
                .conditions
                .iter()
                .map(|c| format!("{} {} {:?}", c.column, c.op.key_symbol(), c.value))
                .collect();
            query.push_str(&format!(" where {}", parts.join(" and ")));
        }
        Preview::new().with_query(query)
    }

    async fn list(&self) -> Result<IndexMap<String, Rec>> {
        self.unreadable()
    }

    async fn get(&self, _id: &str) -> Result<Option<Rec>> {
        self.unreadable()
    }

    async fn count(&self) -> Result<i64> {
        self.unreadable()
    }

    async fn fetch_window(&self, _offset: usize, _limit: usize) -> Result<Page> {
        self.unreadable()
    }

    /// A message as consumed is tested against the conditions in memory, so
    /// a dotted path into a declared or built-in column (`payload.data.type`)
    /// is taken like a column.
    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        let root = condition.column.split('.').next().unwrap_or_default();
        if !self.metadata.columns.contains_key(root) {
            return Err(condition_column_error(&self.metadata, &condition.column));
        }
        self.conditions
            .push(durations::condition(&self.metadata, condition)?);
        Ok(())
    }

    /// Produces `record` as one message, `id` (when given) as its key. The
    /// row comes back as consumers will see it, without `timestamp`.
    async fn insert(
        &self,
        id: Option<&str>,
        record: &Rec,
    ) -> Result<(String, Inserted<CborValue>)> {
        let mut stored = durations::row(&durations::columns(&self.metadata), record.clone())
            .map_err(VantageError::mark_invalid_value)?;
        let message_id = self.topic.produce(id, &stored).await?;
        let mut parts = message_id.rsplitn(3, '/');
        let (offset, partition) = (parts.next(), parts.next());
        if let (Some(partition), Some(offset)) = (partition, offset) {
            for (column, value) in [("partition", partition), ("offset", offset)] {
                if let Ok(n) = value.parse::<i64>() {
                    stored.insert(column.into(), CborValue::Integer(n.into()));
                }
            }
        }
        Ok((message_id, Inserted::Created(stored)))
    }

    /// The topic as a tail: each message that meets the conditions as
    /// `Inserted`, read through share group `<group>.watch` and acked as it
    /// is handed out. A workflow consumes through its own group instead
    /// ([`Topic::subscribe`]).
    async fn watch(&self) -> Result<VistaChangeStream> {
        let mut subscription = self
            .topic
            .subscribe(WATCH_CONSUMER, SubscribeOptions::default())
            .await?;
        let (conditions, metadata) = (self.conditions.clone(), self.metadata.clone());
        let durations = durations::columns(&metadata);
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            // A dropped stream ends the tail before another message is
            // acked; dropping the subscription releases what it holds.
            loop {
                let delivery = tokio::select! {
                    _ = tx.closed() => break,
                    delivery = subscription.next() => delivery,
                };
                let Some(delivery) = delivery else { break };
                let change = match delivery {
                    Err(e) => Err(e),
                    Ok(delivery) => {
                        delivery.ack.ack();
                        let Ok(row) = delivery.row else { continue };
                        match durations::row(&durations, row) {
                            Ok(row) if conditions.iter().all(|c| c.matches(&row, &metadata)) => {
                                Ok(VistaChange::Inserted {
                                    id: delivery.id,
                                    value: row,
                                })
                            }
                            Ok(_) => continue,
                            Err(e) => Err(e),
                        }
                    }
                };
                if tx.send(change).await.is_err() {
                    break;
                }
            }
        });
        Ok(Box::pin(ReceiverStream(rx)))
    }

    /// A topic takes no part in a transaction: inside one it produces as it
    /// does outside.
    fn rebind(&self, _tx: &Transaction) -> Result<Box<dyn TableShell>> {
        Ok(direct(Box::new(self.clone())))
    }
}

struct ReceiverStream<T>(tokio::sync::mpsc::Receiver<T>);

impl<T> futures_core::Stream for ReceiverStream<T> {
    type Item = T;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<T>> {
        self.0.poll_recv(cx)
    }
}
