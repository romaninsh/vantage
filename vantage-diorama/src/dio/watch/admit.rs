//! Holding a pushed change against the Dio's query before it reaches the
//! cache.
//!
//! A narrowed master's change stream is never trusted to filter itself: many
//! backends push every change to the table, whatever the subscriber's
//! conditions. So a change is judged here, against everything the Dio is
//! narrowed by.

use vantage_core::VantageError;
use vantage_vista::{VistaMetadata, VistaQuery};

use crate::dio::DioInner;
use crate::ops::ChangeEvent;

/// What a Dio's follow does with the changes its master pushes, and its hub
/// follower with the rows other Dios over the table publish.
pub(crate) enum Admit {
    /// Nothing narrows the Dio: every change applies as it is.
    All,
    /// A row that fails any of `queries` leaves the set, so it applies as a
    /// delete.
    Matching {
        queries: Vec<VistaQuery>,
        metadata: Box<VistaMetadata>,
    },
    /// The master holds native conditions, which can't be judged in memory:
    /// every change re-reads the set instead.
    Reread,
}

impl Admit {
    /// The rule for `inner`: a change is judged by everything the master
    /// accepted (its conditions and search), plus the residual conditions not
    /// on augmented columns, plus the residual search when the Dio has no
    /// augmentations. A pushed row doesn't carry its augmented values yet, so
    /// the residual clauses that could depend on them are left to the read
    /// path, which evaluates the residual over the hydrated rows.
    ///
    /// The master's conditions and the residual's are taken with their
    /// values as the backend compares them (`Vista::comparable`): a
    /// pushed row holds the typed value (a record link, a datetime), not the
    /// text a filter gave. Durations are compared by length even when the
    /// backend's vista doesn't type them; one that can't be read leaves
    /// nothing to judge by.
    pub(crate) fn for_dio(inner: &DioInner) -> Self {
        let master = &inner.master;
        let Ok(accepted) = inner.canonical_accepted(master.query()) else {
            return Admit::Reread;
        };
        let accepted = master.comparable(&accepted);
        if !accepted.is_locally_evaluable() {
            return Admit::Reread;
        }
        let mut queries = Vec::new();
        if inner.master.is_narrowed() {
            queries.push(accepted);
        }
        let mut residual = inner.without_augmented(&inner.comparable_residual);
        residual.order = None;
        residual.then_by.clear();
        if !residual.conditions.is_empty() || residual.search.is_some() {
            queries.push(residual);
        }
        if queries.is_empty() {
            Admit::All
        } else {
            Admit::Matching {
                queries,
                metadata: Box::new(inner.metadata.clone()),
            }
        }
    }

    /// `change` as it applies to the Dio, or `None` when it can't be judged
    /// (always, under [`Admit::Reread`]) and the set must be re-read instead.
    pub(crate) fn judge(&self, change: ChangeEvent) -> Option<ChangeEvent> {
        match self {
            Admit::All => Some(change),
            Admit::Reread => None,
            Admit::Matching { queries, metadata } => judge(queries, metadata, change),
        }
    }

    /// The delete `change` applies as when its row is outside the Dio's set
    /// whatever its `unread` columns hold. `None` when that can't be told.
    pub(crate) fn turned_away(
        &self,
        change: ChangeEvent,
        unread: &[(String, VantageError)],
    ) -> Option<ChangeEvent> {
        let Admit::Matching { queries, metadata } = self else {
            return None;
        };
        let mut queries = queries.clone();
        for query in &mut queries {
            query
                .conditions
                .retain(|c| unread.iter().all(|(column, _)| *column != c.column));
            // A search reads every column, so it may match by an unread one.
            query.search = None;
        }
        judge(&queries, metadata, change).filter(|c| matches!(c, ChangeEvent::Deleted { .. }))
    }
}

/// `change` as it applies under `queries`, or `None` when its row can't be
/// judged.
fn judge(
    queries: &[VistaQuery],
    metadata: &VistaMetadata,
    change: ChangeEvent,
) -> Option<ChangeEvent> {
    let (id, row) = match &change {
        ChangeEvent::Inserted { id, new: Some(row) }
        | ChangeEvent::Updated { id, new: Some(row) } => (id, row),
        _ => return Some(change),
    };
    for query in queries {
        if !query.matches(row, metadata).ok()? {
            return Some(ChangeEvent::Deleted { id: id.clone() });
        }
    }
    Some(change)
}
