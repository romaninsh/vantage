//! `MongoTableShell` — owns the typed `Table<MongoDB, EmptyEntity>` and
//! exposes it through the `TableShell` boundary.
//!
//! Each spec column carries a BSON path (`column_paths`) which the source uses
//! to walk nested documents on read, reconstruct nested documents on write,
//! and translate filters into Mongo's dot-notation form. When the path map is
//! empty (a bare collection, or a typed `from_table` with no columns), the
//! source falls back to identity passthrough on top-level keys.
//!
//! A clone copies the table's query state (conditions, order, search) and
//! shares the client.

use std::str::FromStr;

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::Result;
use vantage_dataset::Inserted;
use vantage_dataset::traits::{InsertableValueSet, ReadableValueSet, WritableValueSet};
use vantage_table::conditions::ConditionHandle;
use vantage_table::table::Table;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{
    ColumnFamily, Condition, NativeCondition, Page, Preview, SortDirection, TableShell,
    Transaction, Vista, VistaCapabilities, VistaChangeStream, VistaMetadata, direct,
};

use crate::id::MongoId;
use crate::mongodb::MongoDB;
use crate::types::AnyMongoType;
use crate::vista::factory::MongoVistaFactory;
use coerce::{BsonKind, refuse_durations};
use project::{project_record, walk_bson_path};

mod coerce;
mod conditions;
mod import;
mod keyset;
mod narrow;
mod paging;
mod preview;
mod project;
mod refs;
#[cfg(feature = "rhai")]
mod scripted;
mod watch;
mod write;

#[cfg(feature = "rhai")]
pub(crate) use scripted::register_extensions;
#[cfg(feature = "rhai")]
pub use scripted::register_rule_conditions;

#[derive(Clone)]
pub struct MongoTableShell {
    pub(crate) table: Table<MongoDB, EmptyEntity>,
    pub(crate) capabilities: VistaCapabilities,
    pub(crate) metadata: VistaMetadata,
    /// spec column name → BSON path (e.g. `"city"` → `["address", "city"]`).
    /// Empty map ⇒ identity passthrough (bare collections and typed
    /// `from_table` paths without columns).
    pub(crate) column_paths: IndexMap<String, Vec<String>>,
    /// The factory that built this shell (spec resolver, build injector,
    /// live-update override), for the traversal targets and scripts it
    /// builds in turn.
    pub(crate) factory: MongoVistaFactory,
    /// Handle for the active quicksearch condition, removed when the search
    /// is replaced or cleared.
    pub(crate) current_search_handle: Option<ConditionHandle>,
    /// Columns whose table type writes and conditions parse values into;
    /// `date` and `timestamp` among them read back typed (see the `coerce`
    /// module).
    declared: IndexMap<String, BsonKind>,
}

impl MongoTableShell {
    pub(crate) fn new(
        table: Table<MongoDB, EmptyEntity>,
        capabilities: VistaCapabilities,
        metadata: VistaMetadata,
        column_paths: IndexMap<String, Vec<String>>,
        factory: MongoVistaFactory,
    ) -> Self {
        let declared = write::declared_kinds(&table, metadata.id_column.as_deref());
        Self {
            declared,
            table,
            capabilities,
            metadata,
            column_paths,
            factory,
            current_search_handle: None,
        }
    }

    pub(crate) fn parse_id(&self, id: &str) -> MongoId {
        MongoId::from_str(id).unwrap_or_else(|_| MongoId::String(id.to_string()))
    }

    /// The table a list, a window or a cursor page reads: its binary columns
    /// inactive, so the read leaves them out (`{ content: 0 }`) and listing
    /// a hundred rows reads no file. A get of one row reads them. Columns
    /// the table already left inactive stay so; a binary column it chose
    /// stays out too, since a list never reads bytes. Joined columns aren't
    /// named: MongoDB reads them through their joins whatever the set, and
    /// naming one would build its join again.
    fn listed(&self) -> Result<Table<MongoDB, EmptyEntity>> {
        // A roll-up lives among the expressions only, so it would turn
        // inactive below and its refusal would be skipped: check first.
        self.table.check_expressions()?;
        // A joined binary column stays: taking it out would drop its join
        // and renumber the aliases conditions and orders already read.
        let binary: Vec<String> = self
            .table
            .columns()
            .keys()
            .filter(|name| {
                !self.table.is_imported_column(name)
                    && self
                        .metadata
                        .columns
                        .get(name.as_str())
                        .is_some_and(|c| c.family() == Some(ColumnFamily::Binary))
            })
            .cloned()
            .collect();
        let mut table = self.table.clone();
        if binary.is_empty() {
            return Ok(table);
        }
        let active: Vec<String> = table
            .columns()
            .keys()
            .filter(|name| {
                table.is_active_column(name)
                    && !binary.contains(name)
                    && !table.is_imported_column(name)
            })
            .cloned()
            .collect();
        // Taken out and put back, a column is no longer in the active set.
        for name in &binary {
            let column = table.columns()[name.as_str()].clone();
            table.remove_column(name)?;
            table.add_column(column);
        }
        let active: Vec<&str> = active.iter().map(String::as_str).collect();
        table.with_active_columns(&active)
    }

    /// Walk `column_paths` and project each spec column out of the raw doc.
    /// Identity (top-level keys → CBOR) when no paths are configured. A
    /// `date` or `timestamp` column holding something that is no date is an
    /// error.
    fn unflatten_to_cbor(&self, record: Record<AnyMongoType>) -> Result<Record<CborValue>> {
        project_record(
            self.table.table_name(),
            &self.column_paths,
            &self.declared,
            record,
        )
    }

    fn to_rows(
        &self,
        raw: IndexMap<MongoId, Record<AnyMongoType>>,
    ) -> Result<Vec<(String, Record<CborValue>)>> {
        raw.into_iter()
            .map(|(id, record)| Ok((id.to_string(), self.unflatten_to_cbor(record)?)))
            .collect()
    }
}

#[async_trait]
impl TableShell for MongoTableShell {
    fn metadata(&self) -> &VistaMetadata {
        &self.metadata
    }

    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }

    fn driver_name(&self) -> &'static str {
        "mongodb"
    }

    fn preview(&self) -> Preview {
        self.render_preview()
    }

    /// An ordered list breaks ties on `_id`, so it reads the same total order
    /// as the windows over it.
    async fn list(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        let mut table = self.listed()?;
        if !keyset::effective_sort(&table).is_empty() {
            keyset::add_id_tiebreak(&mut table);
        }
        Ok(self
            .to_rows(table.list_values().await?)?
            .into_iter()
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        let record = self.table.get_value(self.parse_id(id)).await?;
        record.map(|r| self.unflatten_to_cbor(r)).transpose()
    }

    async fn count(&self) -> Result<i64> {
        self.table.check_read().await?;
        self.table.data_source().get_table_count(&self.table).await
    }

    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        self.window(offset, limit).await
    }

    /// Keyset pagination; see the `keyset` module.
    async fn fetch_cursor(
        &self,
        token: Option<CborValue>,
        limit: usize,
    ) -> Result<(Page, Option<CborValue>)> {
        self.seek(token, limit).await
    }

    /// A change stream on the collection; see the `watch` module.
    async fn watch(&self) -> Result<VistaChangeStream> {
        watch::watch(self).await
    }

    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        self.apply_condition(condition)
    }

    fn comparable_condition(&self, condition: &Condition) -> Condition {
        self.typed_condition(condition)
    }

    fn add_native_condition(&mut self, condition: NativeCondition) -> Result<()> {
        self.apply_native_condition(condition)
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
        refuse_durations(record)?;
        let mongo_record = self.flatten_for_write(record, None)?;
        let Some(id) = id else {
            let id = self.table.insert_return_id_value(&mongo_record).await?;
            let stored = self.read_back(&id).await?;
            return Ok((id.to_string(), Inserted::Created(stored)));
        };
        let mongo_id = self.parse_id(id);
        let inserted = match self
            .table
            .insert_value(mongo_id.clone(), &mongo_record)
            .await?
        {
            Inserted::Created(row) => Inserted::Created(self.unflatten_to_cbor(row)?),
            Inserted::Existed(row) => Inserted::Existed(self.unflatten_to_cbor(row)?),
            Inserted::Accepted => Inserted::Accepted,
        };
        Ok((mongo_id.to_string(), inserted))
    }

    async fn replace(&self, id: &str, record: &Record<CborValue>) -> Result<Record<CborValue>> {
        refuse_durations(record)?;
        let mongo_id = self.parse_id(id);
        let stored = self.stored_row(&mongo_id).await?;
        let mongo_record = self.flatten_for_write(record, stored.as_ref())?;
        let replaced = self.table.replace_value(mongo_id, &mongo_record).await?;
        self.unflatten_to_cbor(replaced)
    }

    /// An insert of a missing row, a replace of a stored one, each with its
    /// own hooks. Without them it is the driver's replace, which creates a
    /// missing row (inside the set's confinement).
    async fn upsert(&self, id: &str, record: &Record<CborValue>) -> Result<Record<CborValue>> {
        refuse_durations(record)?;
        let mongo_id = self.parse_id(id);
        let stored = self.stored_row(&mongo_id).await?;
        let mongo_record = self.flatten_for_write(record, stored.as_ref())?;
        let upserted = self.table.upsert_value(mongo_id, &mongo_record).await?;
        self.unflatten_to_cbor(upserted)
    }

    async fn patch(&self, id: &str, partial: &Record<CborValue>) -> Result<Record<CborValue>> {
        refuse_durations(partial)?;
        let mongo_id = self.parse_id(id);
        let stored = self.stored_row(&mongo_id).await?;
        let mongo_partial = self.flatten_for_write(partial, stored.as_ref())?;
        let patched = self.table.patch_value(mongo_id, &mongo_partial).await?;
        self.unflatten_to_cbor(patched)
    }

    async fn delete(&self, id: &str) -> Result<()> {
        self.table.delete(self.parse_id(id)).await
    }

    async fn delete_all(&self) -> Result<()> {
        self.table.delete_all().await
    }

    /// All-or-nothing bulk insert in one transaction; see the `import` module.
    async fn import(&self, rows: &IndexMap<String, Record<CborValue>>) -> Result<usize> {
        import::import(self, rows).await
    }

    fn get_ref(&self, relation: &str, row: Option<&Record<CborValue>>) -> Result<Vista> {
        self.ref_target(relation, row)
    }

    /// The table keeps its hooks, conditions and references; only its
    /// datasource runs in the transaction's session. A standalone server has
    /// no transactions, so there the shell writes directly.
    fn rebind(&self, tx: &Transaction) -> Result<Box<dyn TableShell>> {
        let source = self.table.data_source();
        if !source.supports_transactions() {
            return Ok(direct(Box::new(self.clone())));
        }
        let source = source.in_transaction(tx)?;
        Ok(Box::new(Self {
            table: self.table.with_data_source(source),
            ..self.clone()
        }))
    }

    /// BSON constructors (`oid`, `date`, `doc`) plus
    /// `self.with_condition(#{…})`; see `register_extensions`.
    #[cfg(feature = "rhai")]
    fn register_rhai_extensions(&self, engine: &mut vantage_rhai::rhai::Engine) {
        register_extensions(engine);
    }
}
