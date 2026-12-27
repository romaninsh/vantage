use ciborium::Value as CborValue;
use vantage_types::Record;

/// Upstream change observation, applied with
/// [`Dio::apply_change`](crate::Dio::apply_change).
///
/// This is the *external* event vocabulary — what a SurrealDB LIVE
/// stream, a Kafka topic, or a SaaS webhook delivers about the master
/// backend. Distinct from [`crate::dio::DioEvent`], which is the
/// *internal* bus the Dio publishes onto for Sceneries to consume.
///
/// `new` is optional on `Updated` / `Inserted` — the source decides
/// whether to ship the full record. SurrealDB LIVE provides values;
/// a polling diff might only know the id and leave the callback to
/// refetch via `dio.master().get_value(&id)`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ChangeEvent {
    Updated {
        id: String,
        new: Option<Record<CborValue>>,
    },
    Inserted {
        id: String,
        new: Option<Record<CborValue>>,
    },
    Deleted {
        id: String,
    },
    Invalidated,
}

impl ChangeEvent {
    /// The id and the row of a change that carries one.
    pub(crate) fn row_mut(&mut self) -> Option<(&str, &mut Record<CborValue>)> {
        match self {
            Self::Inserted { id, new: Some(row) } | Self::Updated { id, new: Some(row) } => {
                Some((id, row))
            }
            _ => None,
        }
    }
}
