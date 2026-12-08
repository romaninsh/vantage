use vantage_core::{Result, error};
use vantage_vista::{
    Capability, Column, NoExtras, Vista, VistaCapabilities, VistaFactory, VistaMetadata,
};

use crate::decode::BUILT_IN_COLUMNS;
use crate::source::Kafka;
use crate::vista::shell::KafkaShell;
use crate::vista::spec::{KafkaTableExtras, KafkaVistaSpec};

/// Builds a topic's [`Vista`] from its spec over one [`Kafka`] datasource.
pub struct KafkaVistaFactory {
    kafka: Kafka,
}

impl KafkaVistaFactory {
    pub fn new(kafka: Kafka) -> Self {
        Self { kafka }
    }
}

/// The type a built-in column has, as a declared one would spell it.
fn built_in_type(name: &str) -> &'static str {
    match name {
        "partition" | "offset" => "int",
        "timestamp" => "timestamp",
        "headers" | "payload" => "json",
        _ => "string",
    }
}

impl VistaFactory for KafkaVistaFactory {
    type TableExtras = KafkaTableExtras;
    type ColumnExtras = NoExtras;
    type ReferenceExtras = NoExtras;

    /// The declared columns, then the built-in ones a topic doesn't declare.
    /// A message has no column computed by a query, no nested path and no
    /// relation, so a spec declaring one is refused.
    fn build_from_spec(&self, spec: KafkaVistaSpec) -> Result<Vista> {
        let table = spec.name.clone();
        let topic = spec.driver.kafka.topic.clone();
        if topic.is_empty() {
            return Err(error!(
                "a kafka table needs `kafka: { topic }`",
                table = table
            ));
        }
        if let Some(name) = spec.references.keys().chain(spec.contained.keys()).next() {
            return Err(error!(
                "a kafka table has no relations",
                table = table,
                relation = name.clone()
            ));
        }
        let mut metadata = VistaMetadata::new();
        let mut declared = Vec::new();
        for (name, column) in &spec.columns {
            if column.expr.is_some() || column.lazy.is_some() || column.nested_path.is_some() {
                return Err(error!(
                    "a kafka column is a field of the message; `expr`, `lazy` and \
                     `nested_path` aren't supported",
                    table = table,
                    column = name.clone()
                ));
            }
            let mut built = match &column.col_type {
                Some(ty) => Column::new(name, ty),
                None => Column::untyped(name),
            };
            for flag in &column.flags {
                built = built.with_flag(flag.clone());
            }
            metadata = metadata.with_column(built);
            declared.push(name.clone());
        }
        for name in BUILT_IN_COLUMNS {
            if !metadata.columns.contains_key(name) {
                metadata = metadata.with_column(Column::new(name, built_in_type(name)));
            }
        }
        let capabilities: VistaCapabilities = [Capability::Insert, Capability::Subscribe]
            .into_iter()
            .collect();
        let topic = self.kafka.topic(topic, declared);
        Ok(Vista::new(
            table,
            KafkaShell::new(topic, metadata, capabilities),
        ))
    }
}
