use serde::{Deserialize, Serialize};
use vantage_vista::{NoExtras, VistaSpec};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KafkaTableExtras {
    pub kafka: KafkaBlock,
}

/// A table's `kafka:` block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KafkaBlock {
    pub topic: String,
}

pub type KafkaVistaSpec = VistaSpec<KafkaTableExtras, NoExtras, NoExtras>;
