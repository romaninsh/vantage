//! Kafka topics as Vantage tables.
//!
//! A topic is a table whose columns are declared in YAML and whose messages
//! are JSON objects. The table takes two capabilities: `Insert` produces one
//! message, checked against the declared columns; `Subscribe` consumes. A
//! workflow consumes through a share group of its own, `<group>.<workflow>`
//! ([`Topic::subscribe`]), and acks or releases each message on its own.
//!
//! A consumed message is a row: each declared column read from the JSON
//! object (missing ones null), the whole object as `payload`, and the
//! built-in `key`, `partition`, `offset`, `timestamp` and `headers`. Its id
//! is `<topic>/<partition>/<offset>`.

mod consume;
mod decode;
mod produce;
mod source;
mod vista;

pub use consume::{Ack, DEFAULT_DELIVERY_LIMIT, Delivery, SubscribeOptions, Subscription};
pub use decode::{BUILT_IN_COLUMNS, event_key};
pub use source::{Kafka, Topic};
pub use vista::{KafkaBlock, KafkaTableExtras, KafkaVistaFactory, KafkaVistaSpec, WATCH_CONSUMER};
