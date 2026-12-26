//! `RestApiTableShell` — owns the typed `Table<RestApi, EmptyEntity>`
//! and exposes it through the `TableShell` boundary.
//!
//! `RestApi` already speaks `ciborium::Value` natively (the HTTP body
//! is converted at the fetch boundary), so the shell is a pass-through
//! with no per-record translation. A clone copies the table's query state
//! (conditions, order) and shares the HTTP client.
//!
//! The shell reads, and inserts when the table has `api.insert`. Conditions
//! are equality only: each becomes a URL path placeholder, a query param, or
//! an in-memory row filter, as the `RestApi` is configured. A condition names
//! a declared column or a path placeholder (`teams/{team_id}/users`), which
//! the spec needn't declare.

use std::sync::Arc;

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, error};
use vantage_dataset::Inserted;
use vantage_dataset::traits::{ReadableValueSet, WritableValueSet};
use vantage_table::table::Table;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{
    Capability, Condition, FilterOp, Page, Preview, Reference as VistaReference, SortDirection,
    TableShell, Transaction, Vista, VistaCapabilities, VistaMetadata, VistaResolver,
    condition_column_error, direct, unknown_relation, unsupported,
};

use super::factory::RestApiVistaFactory;
use crate::RestApi;
use crate::rest::api::REST_DRIVER;

/// The `TableShell` behind a REST-backed `Vista`: an erased
/// `Table<RestApi, EmptyEntity>` plus the metadata and capabilities the
/// factory harvested. Built by [`RestApiVistaFactory`]; callers drive it
/// through the `Vista` it is wrapped in.
#[derive(Clone)]
pub struct RestApiTableShell {
    pub(crate) table: Table<RestApi, EmptyEntity>,
    pub(crate) capabilities: VistaCapabilities,
    pub(crate) metadata: VistaMetadata,
    /// Set on a shell built from a YAML spec: each reference's target is
    /// built by name through it. A shell wrapped from a typed table has
    /// `None` and traverses the table's own `with_one`/`with_many`.
    pub(crate) resolver: Option<Arc<dyn VistaResolver>>,
    /// The sort set by `set_order`, sent as the API's ordering query param
    /// on every windowed fetch.
    pub(crate) order: Option<(String, SortDirection)>,
}

impl RestApiTableShell {
    pub(crate) fn new(
        table: Table<RestApi, EmptyEntity>,
        capabilities: VistaCapabilities,
        metadata: VistaMetadata,
    ) -> Self {
        Self {
            table,
            capabilities,
            metadata,
            resolver: None,
            order: None,
        }
    }

    pub(crate) fn with_resolver(mut self, resolver: Arc<dyn VistaResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    fn order(&self) -> Option<(&str, SortDirection)> {
        self.order
            .as_ref()
            .map(|(field, dir)| (field.as_str(), *dir))
    }

    /// The bare target of `relation`, before any join narrowing.
    fn ref_target(&self, reference: &VistaReference) -> Result<Vista> {
        if let Some(resolver) = &self.resolver {
            return resolver.vista(&reference.target);
        }
        let target = self.table.get_ref_target_erased(&reference.name)?;
        RestApiVistaFactory::new(self.table.data_source().clone()).from_table(target)
    }
}

#[async_trait]
impl TableShell for RestApiTableShell {
    fn metadata(&self) -> &VistaMetadata {
        &self.metadata
    }

    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }

    fn driver_name(&self) -> &'static str {
        REST_DRIVER
    }

    /// The HTTP GET a read would issue — path template filled in, conditions
    /// lowered to query params, pagination applied.
    fn preview(&self) -> Preview {
        let window = self.table.pagination().map(|p| (p.skip(), p.limit()));
        self.table.data_source().preview_request(
            self.table.table_name(),
            &crate::rest::row_fields(&self.table).durations,
            window,
            self.order(),
            self.table.conditions(),
        )
    }

    /// A window with a limit goes into the request, as `fetch_window` sends
    /// it in place of the table's own. Any other stays a note.
    fn preview_window(&self, offset: usize, limit: Option<usize>) -> Preview {
        match limit {
            Some(limit) if self.capabilities.has(Capability::Window) => {
                self.table.data_source().preview_request(
                    self.table.table_name(),
                    &crate::rest::row_fields(&self.table).durations,
                    Some((offset as i64, limit as i64)),
                    self.order(),
                    self.table.conditions(),
                )
            }
            _ => self.preview().with_window_note(offset, limit),
        }
    }

    /// The table's own read, plus the shell's order, which the table doesn't
    /// hold. Each row is finished (after-load hooks, lazy expressions) as
    /// `list_values` would.
    async fn list(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        self.table.check_read().await?;
        let api = self.table.data_source();
        let mut rows = api.list_ordered(&self.table, self.order()).await?;
        for (id, rec) in rows.iter_mut() {
            self.table.finish_read(id, rec).await?;
        }
        Ok(rows)
    }

    /// The API has no fetch-by-id endpoint the shell can rely on, so the set
    /// is listed and the row picked out.
    async fn get(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        let mut data = self.table.list_values().await?;
        Ok(data.shift_remove(id))
    }

    async fn count(&self) -> Result<i64> {
        self.table.check_read().await?;
        let api = self.table.data_source();
        // Prefer the envelope total (`total_key`) — one cheap request that
        // reflects the active conditions. Falls back to counting fetched rows
        // when no `total_key` is configured.
        if let Some(total) = api
            .fetch_total(
                self.table.table_name(),
                &crate::rest::row_fields(&self.table).durations,
                self.table.conditions(),
            )
            .await?
        {
            return Ok(total);
        }
        api.get_table_count(&self.table).await
    }

    /// An API that pages is asked for the window itself; a REST envelope with
    /// a `total_key` reports the grand total on every reply, so the page
    /// carries it and a grid can size its scrollbar without a second request.
    /// An API that doesn't page answers the leading window from the listing.
    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        if !self.capabilities.has(Capability::Window) {
            return Ok(Page::from_listing(self.list().await?, offset, limit));
        }
        self.table.check_read().await?;
        let id_field = self.table.id_field().map(|c| c.name().to_string());
        let (records, total) = self
            .table
            .data_source()
            .fetch_window_records_counted(
                self.table.table_name(),
                id_field.as_deref(),
                &crate::rest::row_fields(&self.table),
                (offset as i64, limit as i64),
                self.order(),
                self.table.conditions(),
            )
            .await?;
        // This path fetches straight from the API layer, so the table's
        // `list_values` never runs: each row is finished (after-load hooks,
        // a typed table's lazy expressions) here. Spec `lazy:` columns are
        // the Vista's to fill.
        let mut rows: Vec<(String, Record<CborValue>)> = records.into_iter().collect();
        for (id, rec) in rows.iter_mut() {
            self.table.finish_read(id, rec).await?;
        }
        let page = Page::new(rows);
        Ok(match total {
            Some(total) => page.with_total(total),
            None => page,
        })
    }

    /// Equality on a declared column or an endpoint `{placeholder}`, with a
    /// value that renders as one URL param. Null and compound values have no
    /// such form, and a dotted path into a declared column has no param, so
    /// they are refused for the caller to evaluate locally.
    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        let field = condition.column.as_str();
        let known = self.metadata.columns.contains_key(field)
            || crate::rest::placeholders(self.table.table_name()).any(|p| p == field);
        if !known {
            return Err(condition_column_error(&self.metadata, field));
        }
        if condition.op != FilterOp::Eq {
            return unsupported(Capability::FilterOps);
        }
        let condition = crate::rest::with_carrier_operand(
            &crate::eq_condition(field, condition.value.clone()),
            &crate::rest::row_fields(&self.table).durations,
        )?;
        if crate::condition_to_query_param(&condition).is_none() {
            return unsupported(Capability::FilterOps);
        }
        self.table.add_condition(condition);
        Ok(())
    }

    /// One sort at a time, rendered as the API's ordering query param.
    fn set_order(&mut self, order: Option<(&str, SortDirection)>) -> Result<()> {
        if !self.capabilities.has(Capability::Order) {
            return unsupported(Capability::Order);
        }
        let Some((field, dir)) = order else {
            self.order = None;
            return Ok(());
        };
        if !self.table.columns().contains_key(field) {
            return Err(error!("Unknown column for order", field = field));
        }
        self.order = Some((field.to_string(), dir));
        Ok(())
    }

    /// A YAML reference's target is built by name through the resolver; a
    /// typed table's comes from its `with_one`/`with_many`. From a row, the
    /// target is narrowed by the reference's join keys.
    fn get_ref(&self, relation: &str, row: Option<&Record<CborValue>>) -> Result<Vista> {
        let reference = self
            .metadata
            .references
            .get(relation)
            .ok_or_else(|| unknown_relation(relation))?;
        let target = self.ref_target(reference)?;
        match row {
            Some(row) => reference.narrow(target, row),
            None => Ok(target),
        }
    }

    /// POSTs the record through the table, so its insert hooks run. The
    /// endpoint answers with no row or id: the id is the one given, or empty,
    /// and a stored row is the record as sent. The id is never sent, so an
    /// insert without one goes the same way under the empty id and reports
    /// the same outcome.
    async fn insert(
        &self,
        id: Option<&str>,
        record: &Record<CborValue>,
    ) -> Result<(String, Inserted<CborValue>)> {
        let id = id.unwrap_or_default();
        let inserted = self.table.insert_value(id, record).await?;
        Ok((id.to_string(), inserted))
    }

    /// A REST API has no transactions: inside one, the shell works as it
    /// does outside.
    fn rebind(&self, _tx: &Transaction) -> Result<Box<dyn TableShell>> {
        Ok(direct(Box::new(self.clone())))
    }
}
