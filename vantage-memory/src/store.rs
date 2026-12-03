//! The store: named tables with a synchronous API. Sims and other threads
//! call it directly; the async trait layers wrap it.

mod events;
mod hooks;
pub(crate) mod ids;
mod index;
mod query;
mod table;
mod write;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ciborium::Value as CborValue;
use parking_lot::RwLock;
use tokio::sync::Mutex;
use vantage_types::Record;

use hooks::Hooks;

pub use events::MemoryChange;
pub use hooks::AfterWrite;
pub use table::MemoryTable;
pub use write::UpsertOutcome;

/// A stored row, shared between the table, readers and change events.
pub type Row = Arc<Record<CborValue>>;
pub type MemoryTableHandle = Arc<MemoryTable>;

/// How a table stores and identifies rows.
#[derive(Clone, Debug)]
pub struct TableDef {
    pub id_column: String,
    /// Columns with a hash index, used by `Eq` / `InSet` lookups.
    pub indexed: Vec<String>,
    /// Prefix for generated ids (`"T-"` gives `T-1`, `T-2`, …).
    pub id_prefix: Option<String>,
}

impl Default for TableDef {
    fn default() -> Self {
        Self {
            id_column: "id".into(),
            indexed: Vec::new(),
            id_prefix: None,
        }
    }
}

/// How long a transaction waits for another one to finish with the store.
const TRANSACTION_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct MemoryStore {
    tables: Arc<RwLock<HashMap<String, MemoryTableHandle>>>,
    /// Held by the transaction working on the store, from its first use
    /// until it finishes; callers outside a transaction never take it.
    claim: Arc<Mutex<()>>,
    transaction_wait: Duration,
    after_write: Hooks,
}

impl Default for MemoryStore {
    fn default() -> Self {
        let store = Self {
            tables: Arc::default(),
            claim: Arc::default(),
            after_write: Hooks::default(),
            transaction_wait: TRANSACTION_WAIT,
        };
        store.after_write.bind(&store);
        store
    }
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// How long a transaction's first use of the store waits for another
    /// transaction to finish with it before failing (2 s by default). Two
    /// blocks that take two stores in opposite orders would otherwise wait
    /// on each other for good.
    pub fn with_transaction_wait(mut self, wait: Duration) -> Self {
        self.transaction_wait = wait;
        self.after_write.bind(&self);
        self
    }

    /// Replace the after-write hooks. Each runs after every direct write to
    /// any table of this store (insert, replace, upsert that changed the row,
    /// patch, delete), in order, and the first error stops the rest. A
    /// transaction's writes run them at commit, once the store holds them,
    /// so a read inside the open transaction doesn't see a hook's writes
    /// until then.
    ///
    /// A hook's error is kept, first one wins, for
    /// [`take_after_write_error`](Self::take_after_write_error); `insert` and
    /// `insert_as` also return it, though the row is already stored.
    ///
    /// Each hook is handed the store the write landed in, so one copied into
    /// a [`fork`](Self::fork) writes back to the fork, never the parent.
    pub fn set_after_write(&self, hooks: Vec<AfterWrite>) {
        self.after_write.set(hooks);
    }

    /// The first error an after-write hook returned since the last call, from
    /// any write path; clears it.
    pub fn take_after_write_error(&self) -> Option<vantage_core::VantageError> {
        self.after_write.take_error()
    }

    /// Remove every after-write hook.
    pub fn clear_after_write(&self) {
        self.after_write.set(Vec::new());
    }

    /// Runs `f` with after-write hooks off for writes made on this thread, so
    /// a hook can write back without calling itself. It suppresses the hooks
    /// of every store on the thread, not only this one. `f` is synchronous: the
    /// suppression ends when it returns and can't straddle an await.
    pub fn without_hooks<R>(&self, f: impl FnOnce() -> R) -> R {
        hooks::without_hooks(f)
    }

    /// An independent store holding the same data: rows and indexes are
    /// copied, each table's id counter continues from where the source's
    /// stands, and the after-write hooks are copied (setting or clearing them
    /// on one side leaves the other alone). Nothing else is shared. Writes, ids and transactions on
    /// one side never reach the other, and watchers of the source hear
    /// nothing from the fork.
    ///
    /// Tables are copied one at a time, so a concurrent writer can make the
    /// fork inconsistent across tables; fork when the store is quiet.
    ///
    /// ```
    /// # use vantage_memory::MemoryStore;
    /// # use vantage_types::Record;
    /// let store = MemoryStore::new();
    /// store.table("t").insert(Record::new()).unwrap();
    /// let fork = store.fork();
    /// fork.table("t").insert(Record::new()).unwrap();
    /// assert_eq!((store.table("t").len(), fork.table("t").len()), (1, 2));
    /// ```
    pub fn fork(&self) -> MemoryStore {
        let after_write = self.after_write.forked();
        let tables = self
            .tables
            .read()
            .iter()
            .map(|(name, t)| (name.clone(), Arc::new(t.detached_copy(after_write.clone()))))
            .collect();
        let fork = MemoryStore {
            tables: Arc::new(RwLock::new(tables)),
            claim: Arc::default(),
            transaction_wait: self.transaction_wait,
            after_write,
        };
        fork.after_write.bind(&fork);
        fork
    }

    pub(crate) fn claim(&self) -> &Arc<Mutex<()>> {
        &self.claim
    }

    pub(crate) fn transaction_wait(&self) -> Duration {
        self.transaction_wait
    }

    /// The table `name`, created with the default definition if missing.
    pub fn table(&self, name: &str) -> MemoryTableHandle {
        self.define(name, TableDef::default())
    }

    /// The table `name`, created with `def` if missing. An existing table
    /// keeps its original definition.
    pub fn define(&self, name: &str, def: TableDef) -> MemoryTableHandle {
        if let Some(t) = self.tables.read().get(name) {
            return t.clone();
        }
        self.tables
            .write()
            .entry(name.to_string())
            .or_insert_with(|| {
                let mut table = MemoryTable::new(name.to_string(), def);
                table.hooks = self.after_write.clone();
                Arc::new(table)
            })
            .clone()
    }

    /// The table `name` when it exists; never creates one.
    pub(crate) fn existing_table(&self, name: &str) -> Option<MemoryTableHandle> {
        self.tables.read().get(name).cloned()
    }

    pub fn table_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tables.read().keys().cloned().collect();
        names.sort();
        names
    }
}
