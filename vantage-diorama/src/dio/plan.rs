//! Routing a query between the master and diorama.

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_vista::{Condition, FilterOp, Vista, VistaQuery};

use super::DioInner;
use crate::duration::{canonical_condition, canonical_query};

/// Where one query goes: the master narrowed by every clause it accepted, and
/// every clause it didn't. `refused` holds the clauses the master refused and
/// the ones diorama kept for itself (those on augmented columns), so it names
/// everything of the query a read from `narrowed` doesn't reflect. The Dio's
/// own residual is not in it; see [`DioInner::with_own_residual`].
pub(crate) struct Plan {
    pub narrowed: Vista,
    pub refused: VistaQuery,
}

impl DioInner {
    /// Route `query` against this Dio's master: the clauses on augmented
    /// columns stay with diorama, and the rest are offered to the master
    /// through [`Vista::with_query`]. Nothing is dropped; the caller decides
    /// what to do with [`Plan::refused`].
    ///
    /// A search is never offered to a master that already holds one: a shell
    /// replaces its search, so the read would escape the Dio's own. It lands
    /// in `refused` instead, to be evaluated over a complete set.
    ///
    /// Fails when the master rejects a clause outright (an unknown column),
    /// when a value compared with a duration column isn't a duration, and
    /// when `query` holds native conditions.
    pub(crate) fn plan(&self, query: &VistaQuery) -> Result<Plan> {
        self.plan_on(self.master.clone(), query)
    }

    /// [`plan`](Self::plan) against `master`, which a derivation may have
    /// cleared of a clause the query replaces.
    pub(crate) fn plan_on(&self, master: Vista, query: &VistaQuery) -> Result<Plan> {
        let query = canonical_query(query, |c| self.canonical_condition(c))?;
        let (mut offered, mut refused) = self.split_local(query);
        if master.query().search.is_some() {
            refused.search = offered.search.take();
        }
        let (narrowed, from_master) = master.with_query(&offered)?;
        if refused.order.is_none() {
            refused.copy_order_from(&from_master);
        }
        refused.conditions.extend(from_master.conditions);
        if refused.search.is_none() {
            refused.search = from_master.search;
        }
        Ok(Plan { narrowed, refused })
    }

    /// `query` with its values as the cached rows compare: as the master
    /// compares them, durations in the carrier form whether or not the
    /// driver types them itself. A query [`plan`](Self::plan) refuses is
    /// left as it is; no view reads by one.
    pub(crate) fn comparable(&self, query: &VistaQuery) -> VistaQuery {
        match canonical_query(query, |c| self.canonical_condition(c)) {
            Ok(query) => self.master.comparable(&query),
            Err(_) => self.master.comparable(query),
        }
    }

    /// `query`, clauses the master took, with the values it compares
    /// durations with in the carrier form. The master applied them to its
    /// own cells, so only the types it declares count.
    pub(crate) fn canonical_accepted(&self, query: &VistaQuery) -> Result<VistaQuery> {
        canonical_query(query, |c| {
            canonical_condition(c, self.metadata.columns.get(&c.column))
        })
    }

    /// `condition` with a value it compares a duration with in the carrier
    /// form: by the type the master declares for a column of its own, and by
    /// the detail vista's for one an augmentation fills. Text on an augmented
    /// column whose detail vista can't be resolved is refused: nothing says
    /// whether it is a length.
    pub(crate) fn canonical_condition(&self, condition: &Condition) -> Result<Condition> {
        let column = &condition.column;
        let of_master = self.metadata.columns.get(column);
        if of_master.is_some() && !self.is_augmented_column(column) {
            return canonical_condition(condition, of_master);
        }
        match self.detail_column(column) {
            Ok(of_detail) => canonical_condition(condition, of_detail.as_ref().or(of_master)),
            Err(e) if of_master.is_none() && compares_text(condition) => Err(error!(
                format!(
                    "`{column}` can't be compared with text: the detail vista that declares its type can't be resolved"
                ),
                table = self.cache_table_name,
                error = e.to_string()
            )),
            Err(_) => canonical_condition(condition, of_master),
        }
    }

    /// `refused`, what the master left of `query`, with this Dio's own
    /// residual laid over it: every clause a read from the narrowed master
    /// doesn't reflect. The Dio's conditions join the list; its search fills
    /// the slot when `refused` has none, and its order when `query` brings
    /// none of its own (the page then arrives in the master's order, not the
    /// Dio's).
    ///
    /// A query holds one search, so when both are left over only the query's
    /// is named. A search in the result means "a search is left over", and
    /// evaluating the result over a complete set must always also apply the
    /// Dio's residual (`admitted_by_dio` in the table scenery).
    pub(crate) fn with_own_residual(
        &self,
        query: &VistaQuery,
        mut refused: VistaQuery,
    ) -> VistaQuery {
        refused
            .conditions
            .extend(self.residual.conditions.iter().cloned());
        if refused.search.is_none() {
            refused.search = self.residual.search.clone();
        }
        if query.order.is_none() && refused.order.is_none() {
            refused.copy_order_from(&self.residual);
        }
        refused
    }

    /// Whether this Dio's residual narrows its rows: a condition or a search
    /// the master never applied.
    pub(crate) fn residual_narrows(&self) -> bool {
        !self.residual.conditions.is_empty() || self.residual.search.is_some()
    }

    /// Split `query` into what may be offered to the master and the clauses
    /// diorama keeps for itself: conditions on a declared augmented column or
    /// a dotted path under one, and an order with any column on one. The master has never
    /// heard of those columns, and a shell may accept an unknown column only
    /// to fail when it fetches, or filter on a field it doesn't hold and
    /// return the wrong rows. A lift-all augmentation declares no columns, so
    /// its clauses are all offered.
    fn split_local(&self, mut query: VistaQuery) -> (VistaQuery, VistaQuery) {
        let mut kept = VistaQuery::new();
        let (local, offered) = std::mem::take(&mut query.conditions)
            .into_iter()
            .partition(|c| self.is_declared_augmented(&c.column));
        query.conditions = offered;
        kept.conditions = local;
        // The order goes as one: a master can't sort by its own columns
        // and leave an augmented tie-breaker to diorama.
        if query
            .orders()
            .any(|(column, _)| self.is_declared_augmented(column))
        {
            kept.copy_order_from(&query);
            query.order = None;
            query.then_by.clear();
        }
        (query, kept)
    }
}

/// Whether `condition` holds text that a duration column would read as a
/// length.
fn compares_text(condition: &Condition) -> bool {
    condition.op != FilterOp::Like
        && match &condition.value {
            CborValue::Array(items) => items.iter().any(CborValue::is_text),
            value => value.is_text(),
        }
}
