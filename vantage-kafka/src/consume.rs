//! Consuming a topic through a share group: a task owns the consumer (its
//! poll and acknowledge take `&mut`), hands each message out as a
//! [`Delivery`] and applies the [`Ack`]s that come back. A message is held
//! until acked or released; while `max_in_flight` are held the task stops
//! fetching.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use ciborium::Value as CborValue;
use futures_core::Stream;
use kafkit_client::{AcknowledgeType, KafkaShareConsumer, ShareConsumerOptions, ShareRecord};
use tokio::sync::{mpsc, watch};
use vantage_core::{Result, error};
use vantage_types::Record;

use crate::decode::{decode, message_id};
use crate::source::Topic;

/// Deliveries after which a broker archives a message it keeps getting back
/// (`group.share.delivery.count.limit`'s default): its last chance.
pub const DEFAULT_DELIVERY_LIMIT: u16 = 5;

/// How long the task rests after a failed fetch before trying again.
const FETCH_REST: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct SubscribeOptions {
    /// Messages held at once, unacked. The task fetches no more until one
    /// is acked or released.
    pub max_in_flight: usize,
    /// How long one fetch waits for messages.
    pub poll: Duration,
}

impl Default for SubscribeOptions {
    fn default() -> Self {
        Self {
            max_in_flight: 1,
            poll: Duration::from_millis(200),
        }
    }
}

/// One message as consumed, held for its share group until [`Ack`]ed.
pub struct Delivery {
    /// `<topic>/<partition>/<offset>`.
    pub id: String,
    /// The message as a row, or why it can't be one (not JSON, not an
    /// object, no value).
    pub row: std::result::Result<Record<CborValue>, String>,
    /// How many times the message has been delivered, this one included.
    pub delivery_count: u16,
    pub ack: Ack,
}

/// A held message's answer, given once: [`ack`](Self::ack),
/// [`release`](Self::release) or [`reject`](Self::reject). Dropped without
/// one (the last clone gone), the message is released.
#[derive(Clone)]
pub struct Ack {
    inner: Arc<AckInner>,
}

struct AckInner {
    key: RecordKey,
    answered: AtomicBool,
    answers: mpsc::UnboundedSender<(RecordKey, AcknowledgeType)>,
}

type RecordKey = (i32, i64);

impl Ack {
    /// Done with: the group never delivers it again.
    pub fn ack(&self) {
        self.answer(AcknowledgeType::Accept);
    }

    /// Back to the group, delivered again at once (to any member).
    pub fn release(&self) {
        self.answer(AcknowledgeType::Release);
    }

    /// Unprocessable: the group never delivers it again.
    pub fn reject(&self) {
        self.answer(AcknowledgeType::Reject);
    }

    fn answer(&self, kind: AcknowledgeType) {
        self.inner.answer(kind);
    }
}

impl AckInner {
    fn answer(&self, kind: AcknowledgeType) {
        if !self.answered.swap(true, Ordering::SeqCst) {
            let _ = self.answers.send((self.key, kind));
        }
    }
}

impl Drop for AckInner {
    fn drop(&mut self) {
        self.answer(AcknowledgeType::Release);
    }
}

/// The deliveries of one share group's consumer. Dropping it stops the
/// consumer, releasing whatever it holds.
pub struct Subscription {
    deliveries: mpsc::Receiver<Result<Delivery>>,
    stop: watch::Sender<bool>,
}

impl Subscription {
    pub(crate) async fn start(
        topic: Topic,
        share_group: String,
        options: SubscribeOptions,
    ) -> Result<Self> {
        let max_in_flight = options.max_in_flight.max(1);
        let mut consumer = KafkaShareConsumer::connect_with_options(
            topic.kafka().consumer_config(&share_group),
            ShareConsumerOptions::default().with_max_poll_records(max_in_flight as i32),
        )
        .await
        .map_err(|e| topic.kafka().unreachable(e))?;
        consumer
            .subscribe(vec![topic.name().to_string()])
            .await
            .map_err(|e| {
                error!(format!(
                    "kafka: share group `{share_group}` can't subscribe to `{}`: {e}",
                    topic.name()
                ))
                .mark_unavailable()
            })?;
        let (tx, deliveries) = mpsc::channel(max_in_flight);
        let (stop, stopped) = watch::channel(false);
        let task = Consumer {
            consumer,
            topic,
            share_group,
            max_in_flight,
            poll: options.poll,
            held: HashMap::new(),
        };
        tokio::spawn(task.run(tx, stopped));
        Ok(Self { deliveries, stop })
    }

    /// The next delivery; `None` once the consumer has stopped.
    pub async fn next(&mut self) -> Option<Result<Delivery>> {
        self.deliveries.recv().await
    }
}

impl Stream for Subscription {
    type Item = Result<Delivery>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.deliveries.poll_recv(cx)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

struct Consumer {
    consumer: KafkaShareConsumer,
    topic: Topic,
    share_group: String,
    max_in_flight: usize,
    poll: Duration,
    held: HashMap<RecordKey, ShareRecord>,
}

impl Consumer {
    async fn run(mut self, tx: mpsc::Sender<Result<Delivery>>, mut stopped: watch::Receiver<bool>) {
        let (answers, mut answered) = mpsc::unbounded_channel();
        loop {
            while let Ok(answer) = answered.try_recv() {
                self.acknowledge(answer);
            }
            self.commit().await;
            if *stopped.borrow() || tx.is_closed() {
                break;
            }
            if self.held.len() >= self.max_in_flight {
                tokio::select! {
                    _ = stopped.changed() => {}
                    answer = answered.recv() => {
                        if let Some(answer) = answer {
                            self.acknowledge(answer);
                        }
                    }
                }
                continue;
            }
            let records = match self.consumer.poll_for(self.poll).await {
                Ok(records) => records,
                Err(e) => {
                    let e = error!(format!(
                        "kafka: share group `{}` couldn't fetch from `{}`: {e}",
                        self.share_group,
                        self.topic.name()
                    ))
                    .mark_unavailable();
                    if tx.send(Err(e)).await.is_err() {
                        break;
                    }
                    tokio::select! {
                        _ = stopped.changed() => {}
                        () = tokio::time::sleep(FETCH_REST) => {}
                    }
                    continue;
                }
            };
            for record in records.iter() {
                let r = &record.record;
                let key = (r.partition, r.offset);
                let delivery = Delivery {
                    id: message_id(&r.topic, r.partition, r.offset),
                    row: decode(r, self.topic.columns()),
                    delivery_count: u16::try_from(record.delivery_count).unwrap_or(1),
                    ack: Ack {
                        inner: Arc::new(AckInner {
                            key,
                            answered: AtomicBool::new(false),
                            answers: answers.clone(),
                        }),
                    },
                };
                self.held.insert(key, record.clone());
                if tx.send(Ok(delivery)).await.is_err() {
                    break;
                }
            }
        }
        // Whatever is still held goes back to the group for its next member.
        while let Ok(answer) = answered.try_recv() {
            self.acknowledge(answer);
        }
        let held: Vec<RecordKey> = self.held.keys().copied().collect();
        for key in held {
            self.acknowledge((key, AcknowledgeType::Release));
        }
        if let Err(e) = self.consumer.shutdown().await {
            tracing::warn!(share_group = %self.share_group, "kafka consumer didn't shut down cleanly: {e}");
        }
    }

    fn acknowledge(&mut self, (key, kind): (RecordKey, AcknowledgeType)) {
        if let Some(record) = self.held.remove(&key) {
            self.consumer.acknowledge(&record, kind);
        }
    }

    async fn commit(&mut self) {
        if let Err(e) = self.consumer.commit_sync().await {
            tracing::warn!(
                share_group = %self.share_group,
                topic = %self.topic.name(),
                "kafka: acknowledgements weren't sent; their messages come back after the lock \
                 expires: {e}"
            );
        }
    }
}
