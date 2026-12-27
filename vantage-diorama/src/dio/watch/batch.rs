//! Pushed changes applied in as few cache write transactions as possible.
//!
//! A durable cache commits every write transaction to disk, so applying a
//! burst one change at a time costs a commit per row. The follow instead
//! takes every change the stream already has ready and writes each run of up
//! to [`MAX_RUN`] upserts in one transaction. A run's events go out after its
//! commit, and the task yields after each run, so subscribers that keep up
//! read every event. One that still falls behind lags, and every reader of
//! the bus recovers from a lag by re-reading.

use std::sync::Weak;

use ciborium::Value as CborValue;
use futures::{FutureExt, StreamExt};
use indexmap::IndexMap;
use vantage_core::{Result, VantageError};
use vantage_types::Record;
use vantage_vista::{VistaChange, VistaChangeStream};

use super::admit::Admit;
use crate::dio::{Dio, DioEvent, DioInner};
use crate::duration::convert;
use crate::lens::CacheStatus;
use crate::lens::hub::TableChange;
use crate::lens::spawn::EVENT_BUS_CAPACITY;
use crate::ops::ChangeEvent;

/// Most upserts one cache transaction takes: half the event bus, so the
/// run's events fit with room to spare.
const MAX_RUN: usize = EVENT_BUS_CAPACITY / 2;

/// Why a pass ended before the stream ran out of ready changes.
pub(super) enum Tail {
    /// The stream yielded an error.
    Failed(VantageError),
    /// The stream ended.
    Ended,
    /// The Dio dropped mid-pass; what was left is abandoned.
    Dropped,
}

/// How a pass went.
pub(super) struct Pass {
    /// The first change that failed to apply.
    pub applied: Result<()>,
    pub tail: Option<Tail>,
    /// Whether the last re-read of the set worked, `None` when none was made.
    pub reread: Option<bool>,
}

impl Pass {
    fn dropped() -> Self {
        Self {
            applied: Ok(()),
            tail: Some(Tail::Dropped),
            reread: None,
        }
    }
}

/// Apply `first`, then every change `stream` has ready without waiting, in
/// order, each judged by `admit`, to the Dio `dio` points at. Leaves the
/// cache and the bus as [`Dio::apply_change`] one change at a time would:
/// within a run, only the last value per id is written.
///
/// Changes `admit` can't judge cost one re-read of the set, once the ready
/// changes are in, or after at most `MAX_RUN` more changes on a stream that
/// stays ready. So do rows holding a duration that can't be read, unless the
/// row is outside the set whatever its length. The pushed row isn't cached,
/// though the re-read caches what the master's own list returns for it. When
/// that re-read fails it is published as [`DioEvent::RefreshFailed`] and
/// reported in [`Pass::reread`], not as an error: retrying until the master
/// can list the row would hold back every later change.
///
/// A change that fails doesn't stop the ones after it; the first error is
/// returned once every change has been tried. The pass holds the Dio only
/// while it applies a change, so a stream that never runs dry doesn't keep a
/// dropped Dio alive.
pub(super) async fn apply_ready(
    dio: &Weak<DioInner>,
    first: VistaChange,
    stream: &mut VistaChangeStream,
    admit: &Admit,
) -> Pass {
    let upgrade = || dio.upgrade().map(|inner| Dio { inner });
    let mut run = Run::default();
    let mut errors = FirstError::default();
    let mut owed = Reread::None;
    let mut reread = None;
    let mut since_reread = 0;
    let mut next = Some(first);
    let tail = loop {
        let change = match next.take() {
            Some(change) => change,
            None => match stream.next().now_or_never() {
                None => break None,
                Some(Some(Ok(change))) => change,
                Some(Some(Err(e))) => break Some(Tail::Failed(e)),
                Some(None) => break Some(Tail::Ended),
            },
        };
        let Some(dio) = upgrade() else {
            return Pass::dropped();
        };
        // The other Dios over the table get the change as the backend
        // pushed it, not as this Dio's query judges it: a row leaving this
        // Dio's set may be entering theirs. It goes out once this Dio's
        // cache holds it, so a Dio sharing that cache reads the new row. Of
        // a row that can't be taken they hear only that it changed.
        let mut change = ChangeEvent::from(change);
        let (id, unread) = match change.row_mut() {
            Some((id, row)) => (id.to_string(), convert(row, &dio.inner.metadata)),
            None => Default::default(),
        };
        if unread.is_empty() {
            let fact = dio.inner.publishes().then(|| pushed(&dio.inner, &change));
            match admit.judge(change) {
                Some(change) => errors.keep(run.apply(&dio, change).await),
                None => owed = Reread::Retried,
            }
            run.facts.extend(fact);
        } else {
            match admit.turned_away(change, &unread) {
                Some(change) => errors.keep(run.apply(&dio, change).await),
                None => {
                    for (_, e) in &unread {
                        tracing::error!(
                            table = %dio.inner.master.name(),
                            id = %id,
                            error = %e,
                            "watch: a pushed row can't be read; re-reading the set",
                        );
                    }
                    owed = owed.max(Reread::Once);
                }
            }
            run.facts.push(TableChange::Recheck { id });
        }
        // A stream that stays ready doesn't hold a pending re-read back:
        // every `MAX_RUN` changes it runs, and the task yields.
        since_reread += 1;
        if owed != Reread::None && since_reread >= MAX_RUN {
            reread = run.settle(&dio, owed, &mut errors).await.or(reread);
            (owed, since_reread) = (Reread::None, 0);
            tokio::task::yield_now().await;
        }
    };
    let Some(dio) = upgrade() else {
        return Pass::dropped();
    };
    reread = run.settle(&dio, owed, &mut errors).await.or(reread);
    Pass {
        applied: errors.into_result(),
        tail,
        reread,
    }
}

/// The re-read of the set a pass owes for the changes it couldn't judge.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reread {
    None,
    /// For rows that can't be read: tried once, and again by the follow
    /// between later changes.
    Once,
    /// For any other change: a failure is an error of the pass, and the
    /// follow retries it.
    Retried,
}

/// The hub fact for a change the master pushed. A delete pushed over a
/// narrowed set may only mean the row left that set (drivers that judge
/// their own stream report it so), so unless this Dio covers the whole
/// table the others re-check the row rather than delete it. A pushed row
/// has never been through a detail pass, so it is judged `Incomplete`.
fn pushed(inner: &DioInner, change: &ChangeEvent) -> TableChange {
    match change {
        ChangeEvent::Inserted { id, new: Some(row) }
        | ChangeEvent::Updated { id, new: Some(row) } => {
            inner.upserted(id, row.clone(), CacheStatus::Incomplete)
        }
        ChangeEvent::Inserted { id, new: None } | ChangeEvent::Updated { id, new: None } => {
            TableChange::Recheck { id: id.clone() }
        }
        ChangeEvent::Deleted { id } => inner.vanished(id),
        ChangeEvent::Invalidated => TableChange::Invalidated,
    }
}

/// The first of several errors.
#[derive(Default)]
struct FirstError(Option<VantageError>);

impl FirstError {
    fn keep(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.0.get_or_insert(e);
        }
    }

    fn into_result(self) -> Result<()> {
        self.0.map_or(Ok(()), Err)
    }
}

/// Builds the event announcing one id's change.
type EventFor = fn(String) -> DioEvent;

/// Upserts waiting for one commit, and the events to send once it lands.
#[derive(Default)]
struct Run {
    rows: IndexMap<String, Record<CborValue>>,
    events: Vec<(String, EventFor)>,
    /// Hub facts for the changes applied so far, published at the next
    /// flush: after the cache holds them.
    facts: Vec<TableChange>,
}

impl Run {
    /// Apply `change`: an insert or update carrying its row joins the run;
    /// anything else flushes the run, then applies on its own.
    async fn apply(&mut self, dio: &Dio, change: ChangeEvent) -> Result<()> {
        match change {
            ChangeEvent::Inserted {
                id,
                new: Some(record),
            } => {
                self.push(dio, id, record, |id| DioEvent::RecordInserted { id })
                    .await
            }
            ChangeEvent::Updated {
                id,
                new: Some(record),
            } => {
                self.push(dio, id, record, |id| DioEvent::RecordChanged { id })
                    .await
            }
            other => {
                let flushed = self.flush(dio).await;
                let applied = dio.apply_local(other).await;
                flushed.and(applied)
            }
        }
    }

    /// Queue an upsert; a later row for the same id replaces the earlier one.
    /// A full run is flushed.
    async fn push(
        &mut self,
        dio: &Dio,
        id: String,
        record: Record<CborValue>,
        event: EventFor,
    ) -> Result<()> {
        self.rows.insert(id.clone(), record);
        self.events.push((id, event));
        if self.events.len() >= MAX_RUN {
            self.flush(dio).await
        } else {
            Ok(())
        }
    }

    /// Flush the run, then make the re-read `owed`. Returns whether that
    /// worked, `None` when none was made.
    async fn settle(&mut self, dio: &Dio, owed: Reread, errors: &mut FirstError) -> Option<bool> {
        errors.keep(self.flush(dio).await);
        match owed {
            Reread::None => None,
            // The follow re-reads the set for the error.
            Reread::Once if errors.0.is_some() => None,
            Reread::Once => Some(dio.try_reread().await),
            Reread::Retried => {
                let applied = dio.apply_local(ChangeEvent::Invalidated).await;
                let worked = applied.is_ok();
                errors.keep(applied);
                Some(worked)
            }
        }
    }

    /// Commit the run in one transaction, then send its events and the hub
    /// facts waiting, and yield. When the transaction fails, each row is
    /// written on its own and only the rows that landed get their events;
    /// the first failure is returned. The facts go out either way: they
    /// state what the backend holds, whatever this cache managed to store.
    async fn flush(&mut self, dio: &Dio) -> Result<()> {
        let busy = !self.events.is_empty() || !self.facts.is_empty();
        let written = self.write(dio).await;
        for fact in self.facts.drain(..) {
            dio.inner.publish(fact);
        }
        if busy {
            tokio::task::yield_now().await;
        }
        written
    }

    async fn write(&mut self, dio: &Dio) -> Result<()> {
        if self.events.is_empty() {
            return Ok(());
        }
        let rows = std::mem::take(&mut self.rows);
        let events = std::mem::take(&mut self.events);
        let cache = &dio.inner.cache;
        let mut failed = Vec::new();
        let mut errors = FirstError::default();
        if let Err(e) = cache.insert_values(rows.clone()).await {
            tracing::warn!(error = %e, "watch: batched cache write failed; writing rows one by one");
            for (id, record) in &rows {
                if let Err(e) = cache.insert_value(id, record).await {
                    failed.push(id.clone());
                    errors.keep(Err(e));
                }
            }
        }
        for (id, event) in events {
            if !failed.contains(&id) {
                let _ = dio.inner.event_bus.send(event(id));
            }
        }
        errors.into_result()
    }
}
