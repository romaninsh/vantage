//! [`LoadFailure`]: why a view shows no rows for its query.

use std::error::Error;
use std::fmt;

use vantage_core::VantageError;

/// The clause a [`LoadFailure`] names: a condition or the order, on its
/// column, or the search.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Clause {
    Filter(String),
    Order(String),
    Search,
}

impl fmt::Display for Clause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Clause::Filter(column) => write!(f, "filter on {column}"),
            Clause::Order(column) => write!(f, "order on {column}"),
            Clause::Search => f.write_str("search"),
        }
    }
}

/// Why a view has no honest answer for its current query, carried by
/// [`LoadState::Failed`](super::LoadState::Failed).
///
/// A view that pages windows from its master can only show what the master
/// applied. When the master rejects a clause, or refuses one that the view
/// has no complete set to evaluate over, the view withholds its rows rather
/// than present a window as the filtered set. `clause` names the clause when
/// it is known.
///
/// Rows that failed to load name no clause, and `message` is a fixed
/// sentence with at most the source's status: the error itself may carry a
/// query, an address or a password, so it only goes to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadFailure {
    /// The master table the view reads.
    pub table: String,
    pub clause: Option<Clause>,
    pub message: String,
}

impl LoadFailure {
    pub(crate) fn new(table: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            table: table.into(),
            clause: None,
            message: message.into(),
        }
    }

    /// The failure of a load that ended in `error`. The caller logs the
    /// error.
    pub(crate) fn caused(table: impl Into<String>, error: &VantageError) -> Self {
        let status = status_of(error).map_or(String::new(), |s| format!(" (status {s})"));
        Self::new(
            table,
            format!("Could not load these rows{status}. The app log has the reason."),
        )
    }

    pub(crate) fn naming(mut self, clause: Clause) -> Self {
        self.clause = Some(clause);
        self
    }
}

/// The `status` field of `error` or of the first source that has a numeric
/// one.
fn status_of(error: &VantageError) -> Option<u32> {
    std::iter::successors(Some(error), |&e| e.source()?.downcast_ref::<VantageError>())
        .find_map(|e| e.context.get("status")?.trim_matches('"').parse().ok())
}

impl fmt::Display for LoadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.table, self.message)?;
        match &self.clause {
            Some(clause) => write!(f, " ({clause})"),
            None => Ok(()),
        }
    }
}
