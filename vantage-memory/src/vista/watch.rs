//! Live change stream for a `MemoryTableShell`: reduces the store table's
//! `MemoryChange` broadcast to `VistaChange`s scoped to one query snapshot,
//! taken when the watch starts.

use async_stream::{stream, try_stream};
use ciborium::Value as CborValue;
use futures_util::stream::select_all;
use tokio::sync::broadcast::error::RecvError;
use vantage_core::Result;
use vantage_types::Record;
use vantage_vista::{VistaChange, VistaChangeStream};

use crate::duration::Lengths;
use crate::{MemoryChange, MemoryTableHandle, Query, Row};

/// `Invalidated` for every change to any of `tables`: a table with
/// roll-ups, then the tables they read. A changed row alone can't say which
/// rows' computed values moved, or whether they still match.
pub(crate) fn invalidations(tables: &[MemoryTableHandle]) -> VistaChangeStream {
    let streams = tables.iter().map(|table| {
        let mut rx = table.subscribe();
        let s: VistaChangeStream = Box::pin(stream! {
            while let Ok(_) | Err(RecvError::Lagged(_)) = rx.recv().await {
                yield Ok(VistaChange::Invalidated);
            }
        });
        s
    });
    Box::pin(select_all(streams.collect::<Vec<_>>()))
}

/// Each changed row's value goes out as `read` returns it, as a read of the
/// table would. `durations` are the table's duration columns.
pub(crate) fn stream(
    table: MemoryTableHandle,
    query: Query,
    durations: Vec<String>,
    read: impl Fn(Record<CborValue>) -> Result<Record<CborValue>> + Send + 'static,
) -> VistaChangeStream {
    let mut rx = table.subscribe();
    let s = try_stream! {
        loop {
            match rx.recv().await {
                Ok(change) => {
                    let lengths = Lengths::new(&query, &durations);
                    if let Some(vista_change) = to_vista_change(&lengths, change, &read)? {
                        yield vista_change;
                    }
                }
                Err(RecvError::Lagged(_)) => yield VistaChange::Invalidated,
                Err(RecvError::Closed) => break,
            }
        }
    };
    Box::pin(s)
}

fn to_vista_change(
    query: &Lengths<'_>,
    change: MemoryChange,
    read: &impl Fn(Record<CborValue>) -> Result<Record<CborValue>>,
) -> Result<Option<VistaChange>> {
    // A row that couldn't be matched was never shown, and its error is past.
    let was_in = |old: &Row| matches!(query.matching(old), Ok(Some(_)));
    Ok(match change {
        MemoryChange::Inserted { id, row } => match query.matching(&row)? {
            Some(row) => Some(VistaChange::Inserted {
                id,
                value: read((*row).clone())?,
            }),
            None => None,
        },
        MemoryChange::Updated { id, row, old } => match (was_in(&old), query.matching(&row)?) {
            (false, Some(row)) => Some(VistaChange::Inserted {
                id,
                value: read((*row).clone())?,
            }),
            (true, Some(row)) => Some(VistaChange::Updated {
                id,
                value: read((*row).clone())?,
            }),
            (true, None) => Some(VistaChange::Deleted { id }),
            (false, None) => None,
        },
        MemoryChange::Deleted { id, old } => was_in(&old).then_some(VistaChange::Deleted { id }),
        MemoryChange::Reset => Some(VistaChange::Invalidated),
    })
}
