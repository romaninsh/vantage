//! `SqlTableShell` — owns the typed `Table<T, E>` of a SQL dialect and
//! exposes it through the `TableShell` boundary. The shell is generic in `E`
//! so that `with_expression` closures (parameterized over `E`) survive the
//! wrap; `Vista` erases `E` once at the `Box<dyn TableShell>` boundary. A
//! clone copies the table's query state (conditions, order, search) and
//! shares the connection pool.

use std::borrow::Cow;

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, error};
use vantage_dataset::Inserted;
use vantage_dataset::traits::{InsertableValueSet, ReadableValueSet, WritableValueSet};
use vantage_table::conditions::ConditionHandle;
use vantage_table::pagination::Pagination;
use vantage_table::table::Table;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{EmptyEntity, Entity, Record};
use vantage_vista::{
    ColumnFamily, Condition, NativeCondition, Page, Preview, SortDirection, TableShell,
    Transaction, Vista, VistaCapabilities, VistaChangeStream, VistaMetadata,
};

use super::dialect::SqlShellDialect;

/// The vista shell of every SQL dialect; `X` is the dialect's
/// [`Extra`](SqlShellDialect::Extra) state.
#[derive(Clone)]
pub struct SqlTableShell<T, E = EmptyEntity, X = ()>
where
    T: TableSource,
    E: Entity<T::Value>,
{
    pub(crate) table: Table<T, E>,
    pub(crate) capabilities: VistaCapabilities,
    pub(crate) metadata: VistaMetadata,
    /// Handle for the active quicksearch condition, removed when the search
    /// is replaced or cleared.
    pub(crate) current_search_handle: Option<ConditionHandle>,
    // Only MySQL and PostgreSQL carry extra state.
    #[cfg_attr(not(any(feature = "mysql", feature = "postgres")), allow(dead_code))]
    pub(crate) extra: X,
}

impl<T, E, X> SqlTableShell<T, E, X>
where
    T: TableSource,
    E: Entity<T::Value>,
{
    pub(crate) fn new(
        table: Table<T, E>,
        capabilities: VistaCapabilities,
        metadata: VistaMetadata,
        extra: X,
    ) -> Self {
        Self {
            table,
            capabilities,
            metadata,
            current_search_handle: None,
            extra,
        }
    }
}

impl<T, E, X> SqlTableShell<T, E, X>
where
    T: TableSource,
    E: Entity<T::Value>,
{
    /// The table a list or a window reads: without its binary columns, so
    /// listing a hundred rows reads no blob. A get of one row reads them.
    fn listed(&self) -> Result<Cow<'_, Table<T, E>>> {
        let mut binary = self
            .metadata
            .columns
            .iter()
            .filter(|(_, c)| c.family() == Some(ColumnFamily::Binary))
            .map(|(name, _)| name.as_str())
            .peekable();
        if binary.peek().is_none() {
            return Ok(Cow::Borrowed(&self.table));
        }
        let mut table = self.table.clone();
        for name in binary {
            table.remove_column(name)?;
        }
        Ok(Cow::Owned(table))
    }
}

pub(crate) fn cbor_record<T: SqlShellDialect>(record: Record<T::Value>) -> Record<CborValue> {
    record.into_iter().map(|(k, v)| (k, T::cbor(v))).collect()
}

fn cbor_inserted<T: SqlShellDialect>(inserted: Inserted<T::Value>) -> Inserted<CborValue> {
    match inserted {
        Inserted::Created(r) => Inserted::Created(cbor_record::<T>(r)),
        Inserted::Existed(r) => Inserted::Existed(cbor_record::<T>(r)),
        Inserted::Accepted => Inserted::Accepted,
    }
}

pub(crate) fn native_record<T: SqlShellDialect>(record: &Record<CborValue>) -> Record<T::Value> {
    record
        .iter()
        .map(|(k, v)| (k.clone(), T::cell(v.clone())))
        .collect()
}

fn cbor_rows<T, C>(rows: IndexMap<String, Record<T::Value>>) -> C
where
    T: SqlShellDialect,
    C: FromIterator<(String, Record<CborValue>)>,
{
    rows.into_iter()
        .map(|(id, record)| (id, cbor_record::<T>(record)))
        .collect()
}

#[async_trait]
impl<T, E> TableShell for SqlTableShell<T, E, T::Extra>
where
    T: SqlShellDialect,
    E: Entity<T::Value> + 'static,
{
    fn metadata(&self) -> &VistaMetadata {
        &self.metadata
    }

    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }

    fn driver_name(&self) -> &'static str {
        T::DRIVER
    }

    /// The SELECT as it stands, rendered with values inline. The executed
    /// form binds those values as the dialect's parameters instead. A read
    /// that an expression column fails has no query: the note carries the
    /// error the read would return.
    fn preview(&self) -> Preview {
        match self.listed().and_then(|table| T::preview(&table)) {
            Ok(query) => Preview::new().with_query(query),
            Err(e) => Preview::new().with_note(format!("the query can't be built: {e}")),
        }
    }

    async fn list(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        Ok(cbor_rows::<T, _>(self.listed()?.list_values().await?))
    }

    async fn get(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        Ok(self.table.get_value(id).await?.map(cbor_record::<T>))
    }

    async fn count(&self) -> Result<i64> {
        self.table.check_read().await?;
        self.table.data_source().get_table_count(&self.table).await
    }

    /// The window applies to a clone, leaving the shell's query as it was.
    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        let mut window = T::ordered_for_paging(self.listed()?.as_ref());
        window.set_pagination(Some(Pagination::window(offset as i64, limit as i64)));
        Ok(Page::new(cbor_rows::<T, _>(window.list_values().await?)))
    }

    async fn watch(&self) -> Result<VistaChangeStream> {
        self.table.check_read().await?;
        T::watch(self)
    }

    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        self.apply_condition(condition)
    }

    fn comparable_condition(&self, condition: &Condition) -> Condition {
        self.typed_condition(condition)
    }

    fn add_native_condition(&mut self, condition: NativeCondition) -> Result<()> {
        T::add_native_condition(self, condition)
    }

    fn set_search(&mut self, text: Option<&str>) -> Result<()> {
        self.apply_search(text)
    }

    fn set_order(&mut self, order: Option<(&str, SortDirection)>) -> Result<()> {
        self.apply_order(order)
    }

    fn add_order(&mut self, column: &str, dir: SortDirection) -> Result<()> {
        self.push_order(column, dir)
    }

    async fn insert(
        &self,
        id: Option<&str>,
        record: &Record<CborValue>,
    ) -> Result<(String, Inserted<CborValue>)> {
        let native = native_record::<T>(record);
        let Some(id) = id else {
            if self.table.id_is_expression() {
                let (id, inserted) = self.table.insert_derived_value(&native).await?;
                return Ok((id, cbor_inserted::<T>(inserted)));
            }
            let id = self.table.insert_return_id_value(&native).await?;
            let stored = self.read_back(&id).await?;
            return Ok((id, Inserted::Created(stored)));
        };
        let inserted = self.table.insert_value(id, &native).await?;
        Ok((id.to_string(), cbor_inserted::<T>(inserted)))
    }

    async fn replace(&self, id: &str, record: &Record<CborValue>) -> Result<Record<CborValue>> {
        let replaced = self
            .table
            .replace_value(id, &native_record::<T>(record))
            .await?;
        Ok(cbor_record::<T>(replaced))
    }

    /// An insert of a missing row, a replace of a stored one, each with its
    /// own hooks. A table without them goes through the dialect's replace
    /// (`INSERT … ON CONFLICT (id) DO UPDATE` on PostgreSQL and SQLite, an id
    /// lookup then `UPDATE` or `INSERT` on MySQL), which creates a missing row.
    async fn upsert(&self, id: &str, record: &Record<CborValue>) -> Result<Record<CborValue>> {
        let upserted = self
            .table
            .upsert_value(id, &native_record::<T>(record))
            .await?;
        Ok(cbor_record::<T>(upserted))
    }

    async fn patch(&self, id: &str, partial: &Record<CborValue>) -> Result<Record<CborValue>> {
        let patched = self
            .table
            .patch_value(id, &native_record::<T>(partial))
            .await?;
        Ok(cbor_record::<T>(patched))
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.table.delete(id).await
    }

    async fn delete_all(&self) -> Result<()> {
        self.table.delete_all().await
    }

    async fn import(&self, records: &IndexMap<String, Record<CborValue>>) -> Result<usize> {
        T::import(self, records).await
    }

    fn get_ref(&self, relation: &str, row: Option<&Record<CborValue>>) -> Result<Vista> {
        self.ref_target(relation, row)
    }

    /// The table keeps its hooks, conditions and references; only its
    /// datasource runs on `tx`.
    fn rebind(&self, tx: &Transaction) -> Result<Box<dyn TableShell>> {
        let data_source = self.table.data_source().in_transaction(tx)?;
        Ok(Box::new(Self {
            table: self.table.with_data_source(data_source),
            ..self.clone()
        }))
    }

    /// Postgres and MySQL then read `FOR UPDATE`. SQLite renders nothing:
    /// its `BEGIN IMMEDIATE` already holds the write lock. A table over a
    /// query is refused: MySQL would lock none of the rows behind it.
    fn set_lock(&mut self) -> Result<()> {
        if self.table.data_source().transaction().is_none() {
            return Err(error!("lock() needs a transaction"));
        }
        if T::reads_a_query(&self.table) {
            return Err(error!(
                "lock() can't lock the rows of a table over a query; lock the table the query reads",
                table = self.table.table_name()
            ));
        }
        self.table.set_lock();
        Ok(())
    }

    #[cfg(feature = "rhai")]
    fn register_rhai_extensions(&self, engine: &mut vantage_rhai::rhai::Engine) {
        T::register_rhai_extensions(engine);
    }

    #[cfg(feature = "rhai")]
    fn script_table(&self) -> Option<vantage_rhai::rhai::Dynamic> {
        T::script_table(self)
    }

    #[cfg(feature = "rhai")]
    fn script_condition(&self, expr: vantage_rhai::rhai::Dynamic) -> Result<NativeCondition> {
        T::script_condition(expr)
    }
}
