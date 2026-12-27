//! Live follow: push from the master Vista into the cache, for as long as the
//! Dio lives.

pub(crate) mod admit;
mod batch;

use std::sync::{Arc, Weak};
use std::time::Duration;

use futures::StreamExt;
use vantage_core::Result;
use vantage_vista::VistaChangeStream;

use super::{Dio, DioInner};
use admit::Admit;
use batch::{Pass, Tail};

/// A subscription to the master's change stream, made but not yet followed.
///
/// Subscribing and following are separate so a Dio can subscribe before its
/// eager start copies the set and follow once the copy has landed: the stream
/// holds every change made during the copy, and applying them after it means
/// a snapshot taken before a change can't overwrite it.
pub(crate) struct Follower {
    stream: VistaChangeStream,
    admit: Admit,
    dio: Weak<DioInner>,
    cancel: tokio::sync::watch::Receiver<()>,
}

impl Dio {
    /// Subscribe to the master Vista's change stream, for a Dio built with
    /// [`DioBuilder::live`](crate::DioBuilder::live). `None` when the master
    /// doesn't advertise [`Subscribe`](vantage_vista::Capability::Subscribe):
    /// the Lens's `Refresher::every` timer keeps the cache fresh instead.
    ///
    /// The subscription is made before this returns, so a misconfiguration
    /// fails the build.
    pub(crate) async fn subscribe(&self) -> Result<Option<Follower>> {
        let master = self.master();
        if !master
            .capabilities()
            .has(vantage_vista::Capability::Subscribe)
        {
            return Ok(None);
        }
        Ok(Some(self.follower(master.watch().await?)))
    }

    /// [`subscribe`](Self::subscribe), except that a failed subscription
    /// still returns a follower: one over an ended stream, which starts in
    /// its resubscribe loop.
    pub(crate) async fn subscribe_or_retry(&self) -> Option<Follower> {
        match self.subscribe().await {
            Ok(follower) => follower,
            Err(e) => {
                tracing::warn!(
                    table = %self.master().name(),
                    error = %e,
                    "watch: subscribe failed; retrying in the background",
                );
                Some(self.follower(Box::pin(futures::stream::empty())))
            }
        }
    }

    fn follower(&self, stream: VistaChangeStream) -> Follower {
        Follower {
            stream,
            admit: Admit::for_dio(&self.inner),
            dio: Arc::downgrade(&self.inner),
            cancel: self.inner.watch_cancel.subscribe(),
        }
    }

    /// Re-read the set. A failure returns `false`; it is logged, and
    /// published as [`DioEvent::RefreshFailed`](super::DioEvent::RefreshFailed)
    /// so a view can show it.
    async fn try_reread(&self) -> bool {
        let Err(e) = self.refresh().await else {
            return true;
        };
        tracing::error!(
            table = %self.inner.master.name(),
            error = %e,
            "watch: re-reading the set failed; the cache may be out of step until a retry succeeds",
        );
        let _ = self.inner.event_bus.send(super::DioEvent::RefreshFailed {
            error: e.to_string(),
        });
        false
    }
}

impl Follower {
    /// Apply every change the master pushes (SurrealDB LIVE, Postgres
    /// `LISTEN/NOTIFY`), with no polling; changes that arrive together share
    /// one cache transaction.
    ///
    /// Each change is held against the Dio's query first (see [`Admit`]): a
    /// row that falls outside it applies as a delete, and over a query with
    /// native conditions every change re-reads the set.
    ///
    /// Failure is self-correcting rather than silent, which matters because
    /// the task is detached and can't return an error:
    /// - a change that fails to apply triggers a full
    ///   [`refresh`](Dio::refresh), which re-reads the set, so the cache
    ///   can't drift out of step with the backend;
    /// - a pushed row that can't be read re-reads the set too, but a failure,
    ///   logged and published, doesn't hold later changes back: they apply
    ///   while the re-read is retried with backoff between them;
    /// - if the subscription drops (a WebSocket close ends the stream), the
    ///   task backs off, **re-subscribes**, and refreshes to close the gap of
    ///   changes missed while disconnected;
    /// - any other re-read that fails is logged, published as `RefreshFailed`, and
    ///   retried with backoff until one succeeds.
    ///
    /// Holds only a `Weak` to the Dio and returns as soon as the last `Dio`
    /// handle drops, even mid-wait on a stream that never yields or mid
    /// back-off, dropping the stream with it, which releases the backend's
    /// subscription.
    pub(crate) async fn run(mut self) {
        let base = Duration::from_millis(200);
        let mut backoff = base;
        loop {
            if !self.drain(&mut backoff, base).await {
                return;
            }
            if !self.resubscribe(&mut backoff).await {
                return;
            }
        }
    }

    /// Apply the current subscription until it ends. `false` once the Dio
    /// is gone. A re-read still owed for a row that can't be read is retried
    /// when it is due; with none owed there is no timer.
    async fn drain(&mut self, backoff: &mut Duration, base: Duration) -> bool {
        let mut retry_at = None;
        loop {
            let stream = &mut self.stream;
            let next = async {
                match retry_at {
                    // The timer goes first, so a busy stream can't starve it.
                    Some(at) => tokio::select! {
                        biased;
                        _ = tokio::time::sleep_until(at) => None,
                        next = stream.next() => Some(next),
                    },
                    None => Some(stream.next().await),
                }
            };
            let Some(next) = until_dio_drops(&mut self.cancel, next).await else {
                return false;
            };
            let Some(next) = next else {
                let Some(inner) = self.dio.upgrade() else {
                    return false;
                };
                let worked = catch_up(Dio { inner }).await;
                retry_at = (!worked).then(|| retry_after(backoff));
                continue;
            };
            let Some(item) = next else { return true };
            let first = match item {
                Ok(change) => change,
                Err(e) => {
                    tracing::warn!(error = %e, "watch: stream error; resubscribing");
                    return true;
                }
            };
            let Pass {
                applied,
                tail,
                reread,
            } = batch::apply_ready(&self.dio, first, &mut self.stream, &self.admit).await;
            if let Some(worked) = reread {
                // The followers missed what this Dio did while it owed one.
                if worked
                    && retry_at.is_some()
                    && let Some(inner) = self.dio.upgrade()
                {
                    inner.publish(crate::lens::hub::TableChange::Invalidated);
                }
                retry_at = (!worked).then(|| retry_after(backoff));
            }
            match applied {
                Ok(()) if retry_at.is_some() => {}
                Ok(()) => *backoff = base,
                // A change failed to apply, so the cache may be out of step
                // for its rows. Re-read the whole set so the view can't drift
                // silently; when the stream also ended, the resubscribe
                // re-reads.
                Err(e) => {
                    tracing::error!(
                        table = %self.table(),
                        error = %e,
                        "watch: apply failed; re-reading the set",
                    );
                    if tail.is_none() && !self.reread(backoff).await {
                        return false;
                    }
                    retry_at = None;
                }
            }
            match tail {
                None => {}
                Some(Tail::Dropped) => return false,
                Some(Tail::Ended) => return true,
                Some(Tail::Failed(e)) => {
                    tracing::warn!(error = %e, "watch: stream error; resubscribing");
                    return true;
                }
            }
        }
    }

    /// The subscription ended (a dropped connection yields `None`). Reconnect
    /// with backoff, then re-read the set to recover anything missed during
    /// the gap. `false` once the Dio is gone.
    async fn resubscribe(&mut self, backoff: &mut Duration) -> bool {
        loop {
            let retry = tokio::time::sleep_until(retry_after(backoff));
            if until_dio_drops(&mut self.cancel, retry).await.is_none() {
                return false;
            }
            // Subscribe without holding the Dio, so it can still drop while
            // the backend is slow to answer.
            let Some(master) = self.dio.upgrade().map(|inner| inner.master.clone()) else {
                return false;
            };
            let Some(subscribed) = until_dio_drops(&mut self.cancel, master.watch()).await else {
                return false;
            };
            match subscribed {
                Ok(fresh) => {
                    self.stream = fresh;
                    return self.reread(backoff).await;
                }
                Err(e) => tracing::warn!(
                    table = %self.table(),
                    error = %e,
                    "watch: resubscribe failed; retrying",
                ),
            }
        }
    }

    /// Re-read the set, retrying with backoff until a re-read succeeds: the
    /// cache may be out of step with the master until one does, and a
    /// refresh is never a silent no-op. Each failure is logged and
    /// published as [`DioEvent::RefreshFailed`](super::DioEvent::RefreshFailed),
    /// so a view can show it. Changes arriving meanwhile wait in the stream
    /// and apply after. `false` once the Dio is gone.
    async fn reread(&mut self, backoff: &mut Duration) -> bool {
        loop {
            let Some(inner) = self.dio.upgrade() else {
                return false;
            };
            if catch_up(Dio { inner }).await {
                return true;
            }
            let retry = tokio::time::sleep_until(retry_after(backoff));
            if until_dio_drops(&mut self.cancel, retry).await.is_none() {
                return false;
            }
        }
    }

    /// The master's name, for the log, or an empty one once the Dio is gone.
    fn table(&self) -> String {
        self.dio
            .upgrade()
            .map(|inner| inner.master.name().to_string())
            .unwrap_or_default()
    }
}

/// Re-read the set after a gap, and tell the Dios following this one's
/// changes through the hub, who missed it too. Returns whether it worked.
async fn catch_up(dio: Dio) -> bool {
    use std::sync::atomic::Ordering::Relaxed;

    let published = dio.inner.published.load(Relaxed);
    if !dio.try_reread().await {
        return false;
    }
    let inner = &dio.inner;
    tracing::info!(table = %inner.master.name(), "watch: re-read the set");
    // A re-read publishes its diff only when it reconciled over a whole copy;
    // any other (an augmentation pass, a paged or lazy cache, a refresher
    // writing the cache itself) tells them nothing, so they re-read their own
    // sets.
    if inner.published.load(Relaxed) == published {
        inner.publish(crate::lens::hub::TableChange::Invalidated);
    }
    true
}

/// When to try again after a failure, `backoff` from now, which doubles for
/// the next one, up to 30 s.
fn retry_after(backoff: &mut Duration) -> tokio::time::Instant {
    let at = tokio::time::Instant::now() + *backoff;
    *backoff = (*backoff * 2).min(Duration::from_secs(30));
    at
}

/// Run `fut` unless the Dio drops first. `None` means it dropped and `fut`
/// was abandoned. Nothing is ever sent on the channel, so `changed()` only
/// resolves when the sender closes with the last Dio handle.
pub(crate) async fn until_dio_drops<F: std::future::Future>(
    cancel: &mut tokio::sync::watch::Receiver<()>,
    fut: F,
) -> Option<F::Output> {
    use futures::future::{Either, select};
    let fut = std::pin::pin!(fut);
    let dropped = std::pin::pin!(cancel.changed());
    match select(fut, dropped).await {
        Either::Left((output, _)) => Some(output),
        Either::Right(_) => None,
    }
}
