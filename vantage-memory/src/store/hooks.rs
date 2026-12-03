//! After-write hooks: callbacks the store runs once a write has landed.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use ciborium::Value as CborValue;
use parking_lot::{Mutex, RwLock};
use vantage_core::{Result, VantageError, error};
use vantage_types::Record;

use super::{MemoryStore, MemoryTableHandle};

/// Called with `(store, table, id, row)` after a write: the store the write
/// landed in (a fork's hook gets the fork, never the parent), then the stored
/// row for an insert, replace, upsert or patch, `None` for a delete.
///
/// It runs after the table's lock is released, so it may read the store. A
/// write it makes fires the hooks again unless it goes through
/// [`MemoryStore::without_hooks`](super::MemoryStore::without_hooks).
pub type AfterWrite =
    Arc<dyn Fn(&MemoryStore, &str, &str, Option<&Record<CborValue>>) -> Result<()> + Send + Sync>;

/// What a hook needs to be handed its store: weak, so the tables don't keep
/// the store alive.
struct Home {
    tables: Weak<RwLock<HashMap<String, MemoryTableHandle>>>,
    claim: Weak<tokio::sync::Mutex<()>>,
    transaction_wait: Duration,
}

/// The hooks of one store, shared by its tables, and the first error any of
/// them returned since it was last taken.
#[derive(Clone, Default)]
pub(super) struct Hooks {
    list: Arc<Mutex<Vec<AfterWrite>>>,
    error: Arc<Mutex<Option<VantageError>>>,
    home: Arc<Mutex<Option<Home>>>,
}

thread_local! {
    static SUPPRESSED: Cell<u32> = const { Cell::new(0) };
}

impl Hooks {
    pub(super) fn set(&self, hooks: Vec<AfterWrite>) {
        *self.list.lock() = hooks;
    }

    /// A store of its own, holding the same hooks and no pending error.
    pub(super) fn forked(&self) -> Hooks {
        Hooks {
            list: Arc::new(Mutex::new(self.list.lock().clone())),
            error: Arc::default(),
            home: Arc::default(),
        }
    }

    /// Record the store these hooks belong to; call again when its wait changes.
    pub(super) fn bind(&self, store: &MemoryStore) {
        *self.home.lock() = Some(Home {
            tables: Arc::downgrade(&store.tables),
            claim: Arc::downgrade(&store.claim),
            transaction_wait: store.transaction_wait,
        });
    }

    /// The store these hooks belong to; `None` once it has been dropped.
    fn store(&self) -> Option<MemoryStore> {
        let home = self.home.lock();
        let home = home.as_ref()?;
        Some(MemoryStore {
            tables: home.tables.upgrade()?,
            claim: home.claim.upgrade()?,
            transaction_wait: home.transaction_wait,
            after_write: self.clone(),
        })
    }

    pub(super) fn take_error(&self) -> Option<VantageError> {
        self.error.lock().take()
    }

    /// Run every hook, stopping at the first error, which is also kept for
    /// `take_error` when none is pending. The hooks are copied out first, so
    /// one may set or clear them while it runs.
    pub(super) fn fire(
        &self,
        table: &str,
        id: &str,
        row: Option<&Record<CborValue>>,
    ) -> Result<()> {
        if SUPPRESSED.get() > 0 {
            return Ok(());
        }
        let hooks = self.list.lock().clone();
        if hooks.is_empty() {
            return Ok(());
        }
        // A table handle that outlived its store has nothing to hand the hooks.
        let Some(store) = self.store() else {
            return Ok(());
        };
        hooks
            .iter()
            .try_for_each(|hook| hook(&store, table, id, row))
            .inspect_err(|e| {
                self.error
                    .lock()
                    .get_or_insert_with(|| error!(e.to_string()));
            })
    }
}

/// Runs `f` with hooks off on this thread. `f` is synchronous, so the
/// suppression can't outlive it across an await.
pub(super) fn without_hooks<R>(f: impl FnOnce() -> R) -> R {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            SUPPRESSED.set(SUPPRESSED.get() - 1);
        }
    }
    SUPPRESSED.set(SUPPRESSED.get() + 1);
    let _restore = Restore;
    f()
}
