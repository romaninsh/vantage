//! A topic as a [`Vista`](vantage_vista::Vista):the YAML spec, its factory, and the shell.

mod durations;
mod factory;
mod shell;
mod spec;

pub use factory::KafkaVistaFactory;
pub use shell::WATCH_CONSUMER;
pub use spec::{KafkaBlock, KafkaTableExtras, KafkaVistaSpec};
