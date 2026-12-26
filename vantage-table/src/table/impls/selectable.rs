use std::cell::Cell;
use std::sync::Arc;

use vantage_core::{Result, error};
use vantage_expressions::traits::selectable::Selectable;
use vantage_expressions::{Expression, Expressive, SelectableDataSource, expr_any};
use vantage_types::{EmptyEntity, Entity};

use crate::{
    column::core::ColumnType,
    source::{SelectSeed, SelectSource},
    table::Table,
    traits::column_like::ColumnLike,
    traits::table_source::TableSource,
};

use super::rollup::is_duration;

thread_local! {
    /// Set while a dotted column's target is built only to look the column up.
    /// That build leaves out the target's own dotted columns: nothing traverses
    /// them, and a self-reference (`manager.name` on `employee`) or a cycle of
    /// them would otherwise rebuild the tables until the stack runs out.
    static RESOLVING_DOTTED: Cell<bool> = const { Cell::new(false) };
}

/// Marks this thread as resolving a dotted column until dropped, restoring the
/// previous state (an error or panic mid-build included).
struct ResolvingDotted(bool);

impl ResolvingDotted {
    fn enter() -> Self {
        Self(RESOLVING_DOTTED.with(|r| r.replace(true)))
    }
}

impl Drop for ResolvingDotted {
    fn drop(&mut self) {
        RESOLVING_DOTTED.with(|r| r.set(self.0));
    }
}

fn resolving_dotted() -> bool {
    RESOLVING_DOTTED.with(Cell::get)
}

/// Where a dotted column's chain of `has_one` hops leads.
struct HasOneTarget<T: TableSource> {
    /// The last hop's target.
    table: Table<T, EmptyEntity>,
    /// Each hop's foreign-key/link field, in hop order. A backend-native path
    /// follows these fields; the relation names only address the refs
    /// registry.
    link_fields: Vec<String>,
    /// The first hop that isn't one key on its target's id. A native path
    /// follows the link a key holds, so it can't take that hop.
    keyed_hop: Option<String>,
}

impl<T, E> Table<T, E>
where
    T: SelectableDataSource<T::Value, T::Condition> + TableSource,
    T::Source: SelectSeed<T::Select, T::Value, T::Condition>,
    T::Value: From<String>, // that's because table is specified as a string
    E: Entity<T::Value>,
{
    /// Create a bare select with source, conditions, ordering, and pagination —
    /// but no fields. Used by `select_column` and aggregates to avoid evaluating
    /// all expressions.
    pub fn select_empty(&self) -> T::Select {
        let mut select = self.data_source.select();
        self.source.seed(&mut select);

        for condition in self.conditions.values() {
            select.add_where_condition(condition.clone());
        }

        for (expr, direction) in self.order_by.values() {
            let order = match direction {
                crate::sorting::SortDirection::Ascending => vantage_expressions::Order::Asc,
                crate::sorting::SortDirection::Descending => vantage_expressions::Order::Desc,
            };
            select.add_order_by(expr.clone(), order);
        }

        if let Some(pagination) = &self.pagination {
            select.set_limit(Some(pagination.limit()), Some(pagination.skip()));
        }

        select
    }

    /// Create a select query with table configuration applied.
    ///
    /// Panics if an expression callback fails; use
    /// [`try_select`](Self::try_select).
    pub fn select(&self) -> T::Select {
        self.try_select().unwrap_or_else(|e| panic!("{e}"))
    }

    /// Create a select query with table configuration applied. Runs the
    /// callback of each expression column in the projection, and of no
    /// other; a failing callback's error names its column and table.
    pub fn try_select(&self) -> Result<T::Select> {
        let mut select = self.select_empty();

        for column in self.columns.values() {
            // Lazy-expression columns exist only on returned records — the
            // source has no such field to project (SQLite would silently
            // degrade the unknown quoted identifier to a string literal;
            // other SQL backends would error).
            if self.lazy_expressions.contains_key(column.name()) {
                continue;
            }
            // With an active-column set, project only its members. The id
            // column is always projected — consumers rely on it to key rows.
            if !self.is_active_column(column.name()) {
                continue;
            }
            if let Some(expr) = self.try_expression_column(column.name())? {
                self.data_source.add_select_column(
                    &mut select,
                    expr_any!("({})", (expr)),
                    Some(column.name()),
                );
            } else if let Some(alias) = column.alias() {
                let expr = self.data_source.expr(column.name(), vec![]);
                self.data_source
                    .add_select_column(&mut select, expr, Some(alias));
            } else {
                select.add_field(column.name());
            }
        }

        for name in self.expressions.keys() {
            if !self.columns.contains_key(name)
                && self.is_active_column(name)
                && let Some(expr) = self.try_expression_column(name)?
            {
                self.data_source.add_select_column(
                    &mut select,
                    expr_any!("({})", (expr)),
                    Some(name),
                );
            }
        }

        Ok(select)
    }

    /// A select of this table's rows with one field: `column`, or its
    /// expression when it is an expression column. No other callback runs.
    /// Used for `IN (subquery)` joins and by aggregates.
    pub fn try_select_only<Type>(&self, column: &T::Column<Type>) -> Result<T::Select>
    where
        Type: ColumnType,
    {
        let mut select = self.select_empty();
        select.clear_order_by();
        match self.try_expression_column(column.name())? {
            Some(expr) => select.add_expression(expr_any!("({})", (expr))),
            None => select.add_field(column.name()),
        }
        Ok(select)
    }
    /// Get count of records in the table
    pub async fn get_count(&self) -> Result<i64> {
        self.check_read().await?;
        self.data_source.get_table_count(self).await
    }

    /// Get sum of a column in the table
    pub async fn get_sum(&self, column: &T::Column<T::AnyType>) -> Result<T::Value> {
        self.check_read().await?;
        self.data_source.get_table_sum(self, column).await
    }

    /// Get max of a column in the table
    pub async fn get_max(&self, column: &T::Column<T::AnyType>) -> Result<T::Value> {
        self.check_read().await?;
        self.data_source.get_table_max(self, column).await
    }

    /// Get min of a column in the table
    pub async fn get_min(&self, column: &T::Column<T::AnyType>) -> Result<T::Value> {
        self.check_read().await?;
        self.data_source.get_table_min(self, column).await
    }

    /// Create a count query expression (does not execute).
    /// The result is wrapped in parentheses so it's safe to nest as a subquery.
    pub fn get_count_query(&self) -> Expression<T::Value> {
        expr_any!("({})", (self.select_empty().as_count()))
    }

    /// Create a sum query expression for a column (does not execute).
    /// The result is wrapped in parentheses so it's safe to nest as a subquery.
    pub fn get_sum_query<Type>(&self, column: &T::Column<Type>) -> Expression<T::Value>
    where
        Type: ColumnType,
        T::Column<Type>: Expressive<T::Value>,
    {
        self.aggregate_of(column, |rows, value| rows.as_sum(value))
    }

    /// `aggregate` over `column` of this table's rows, in parentheses.
    fn aggregate_of<Type>(
        &self,
        column: &T::Column<Type>,
        aggregate: impl FnOnce(T::Select, Expression<T::Value>) -> Expression<T::Value>,
    ) -> Expression<T::Value>
    where
        Type: ColumnType,
        T::Column<Type>: Expressive<T::Value>,
    {
        let duration = is_duration(column.name(), column.get_type());
        self.data_source
            .typed_aggregate(duration, column.expr(), |value| {
                expr_any!("({})", (aggregate(self.select_empty(), value)))
            })
    }

    /// Create a min query expression for a column (does not execute), in
    /// parentheses like [`Self::get_sum_query`].
    pub fn get_min_query<Type>(&self, column: &T::Column<Type>) -> Expression<T::Value>
    where
        Type: ColumnType,
        T::Column<Type>: Expressive<T::Value>,
    {
        self.aggregate_of(column, |rows, value| rows.as_min(value))
    }

    /// Create a max query expression for a column (does not execute), in
    /// parentheses like [`Self::get_sum_query`].
    pub fn get_max_query<Type>(&self, column: &T::Column<Type>) -> Expression<T::Value>
    where
        Type: ColumnType,
        T::Column<Type>: Expressive<T::Value>,
    {
        self.aggregate_of(column, |rows, value| rows.as_max(value))
    }

    /// Create an average query expression for a column (does not execute), in
    /// parentheses like [`Self::get_sum_query`].
    pub fn get_avg_query<Type>(&self, column: &T::Column<Type>) -> Expression<T::Value>
    where
        Type: ColumnType,
        T::Column<Type>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        self.aggregate_of(column, |rows, value| rows.as_avg(value))
    }

    /// Create a subquery expression that selects a single column from this table.
    ///
    /// Builds `SELECT field FROM table WHERE conditions` — useful as a correlated
    /// subquery inside `with_expression`. Returns `None` if `field` is not a
    /// column on this table (mirroring [`get_column_expr`](Self::get_column_expr),
    /// its panic on a failing expression callback included);
    /// when the caller hardcodes a known column name, `.expect(...)` is fine:
    ///
    /// ```rust,ignore
    /// .with_expression("category", |t| {
    ///     t.get_subquery_as::<Category>("category").unwrap()
    ///         .select_column("name")
    ///         .expect("Category has a 'name' column")
    /// })
    /// ```
    pub fn select_column(&self, field: &str) -> Option<Expression<T::Value>>
    where
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        Some(self.select_expression(self.get_column_expr(field)?))
    }

    /// Wrap an arbitrary expression as a single-column subquery over this
    /// table's source and conditions: `(SELECT <expr> FROM table WHERE …)`.
    ///
    /// Extracted from [`select_column`](Self::select_column) so a traversal
    /// expression can nest one subquery inside another (multi-hop implicit
    /// references). Fields and ordering are cleared — only `expr` is projected.
    pub fn select_expression(&self, expr: Expression<T::Value>) -> Expression<T::Value>
    where
        T::Select: Expressive<T::Value>,
    {
        let mut select = self.select_empty();
        select.clear_fields();
        select.clear_order_by();
        select.add_expression(expr);
        select.expr()
    }

    /// Restrict this table to an explicit set of columns, and import **implicit
    /// references** — dotted names that traverse declared `has_one` relations
    /// and surface the target's field as a read-only, typed column aliased
    /// under the literal dotted name.
    ///
    /// ```rust,ignore
    /// let orders = Order::sqlite_table(db)
    ///     .with_active_columns(&["id", "client.name", "client.bakery.name"])?;
    /// // SELECT id,
    /// //   (SELECT name FROM client WHERE client.id = client_order.client_id) AS "client.name",
    /// //   (SELECT (SELECT name FROM bakery WHERE bakery.id = client.bakery_id)
    /// //      FROM client WHERE client.id = client_order.client_id)           AS "client.bakery.name"
    /// // FROM client_order
    /// ```
    ///
    /// A non-dotted entry restricts projection to an existing column or
    /// expression column (exactly today's declared set). A dotted entry `a.b…c`
    /// resolves `a`, `b`… as `has_one` relations and `c` as a column on the
    /// final target. Everything is validated here, so every failure is a
    /// **build-time** error, never a fetch-time surprise: unknown column,
    /// unknown relation, a `has_many` hop, or a backend that cannot lower
    /// traversal into its query (e.g. CSV, REST). Same-datasource
    /// only; cross-datasource traversal is a Diorama augmentation concern.
    pub fn with_active_columns(mut self, cols: &[&str]) -> Result<Self>
    where
        T: 'static,
        E: 'static,
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        for &col in cols {
            let parts: Vec<&str> = col.split('.').collect();
            if parts.iter().any(|p| p.is_empty()) {
                return Err(error!("invalid active column name", column = col));
            }

            if parts.len() >= 2 {
                // A target built only to look up a dotted column carries no
                // dotted columns of its own (see `RESOLVING_DOTTED`).
                if resolving_dotted() {
                    continue;
                }
                self.import_dotted_column(col)?;
                self.active_columns
                    .get_or_insert_with(Default::default)
                    .insert(col.to_string());
            } else {
                // Expression columns registered via `with_expression` alone
                // (no column def) are projectable too — activating them must
                // work, or an active set would silently drop them for good.
                if !self.columns.contains_key(col) && !self.expressions.contains_key(col) {
                    return Err(error!("unknown active column", column = col));
                }
                self.active_columns
                    .get_or_insert_with(Default::default)
                    .insert(col.to_string());
            }
        }
        Ok(self)
    }

    /// Import a dotted implicit-reference column (`a.b…c`) **additively**:
    /// the column joins the projection without restricting it, so the
    /// declared columns keep flowing. Use this to give one consumer (an API
    /// vista, a page) an extra traversal column that the shared table
    /// definition does not carry.
    pub fn with_imported_column(mut self, col: &str) -> Result<Self>
    where
        T: 'static,
        E: 'static,
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        self.import_dotted_column(col)?;
        Ok(self)
    }

    /// In-place form of [`with_imported_column`](Self::with_imported_column).
    pub fn add_imported_column(&mut self, col: &str) -> Result<()>
    where
        T: 'static,
        E: 'static,
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        self.import_dotted_column(col)
    }

    /// Shared body of the dotted branch: validate the `has_one` chain, lower
    /// it to an expression (native idiom path or nested subqueries), register
    /// the dotted alias as a column + expression and mark it imported. Does
    /// NOT touch `active_columns` — the caller decides whether the projection
    /// is restricted.
    fn import_dotted_column(&mut self, col: &str) -> Result<()>
    where
        T: 'static,
        E: 'static,
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        let parts: Vec<&str> = col.split('.').collect();
        if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
            return Err(error!("invalid dotted column name", column = col));
        }
        let column = parts[parts.len() - 1];
        let hops = &parts[..parts.len() - 1];
        if resolving_dotted() {
            return Ok(());
        }

        if !self.data_source().supports_traversal() {
            return Err(error!(
                "backend does not support implicit-reference traversal in columns",
                column = col
            ));
        }

        // Every table built from here to the lowering below is built only to
        // look the column up.
        let resolving = ResolvingDotted::enter();
        let HasOneTarget {
            table: target,
            link_fields: fk_hops,
            keyed_hop: keyed,
        } = self.resolve_has_one_target(hops)?;
        let computed = target.is_calculated_column(column);
        if !computed && !target.columns().contains_key(column) {
            return Err(error!(
                "implicit reference target has no such column",
                column = column
            ));
        }

        // Lower to an expression: native path first, else the generic
        // nested correlated-subquery chain. The native path receives
        // the foreign-key/link *fields*, not the relation names — a
        // SurrealDB idiom path traverses record-link fields, and a
        // relation is free to be named differently from its FK
        // (`with_one("owner", "client", …)` must lower to
        // `client.name`, not the nonexistent `owner.name`). A computed target
        // column has no field to follow, so it takes the subquery chain,
        // which renders the target's expression; a backend with a native
        // path (SurrealDB) reads a list of rows there, not one value, so it
        // is refused.
        let fk_refs: Vec<&str> = fk_hops.iter().map(String::as_str).collect();
        let native = self.data_source().traversal_path_expr(&fk_refs, column);
        if let (Some(_), Some(relation)) = (&native, &keyed) {
            return Err(error!(
                format!(
                    "dotted column `{col}`: relation `{relation}` isn't one key on its \
                     target's id; this backend follows the link a key holds"
                ),
                column = col,
                relation = relation.as_str()
            ));
        }
        let expr = match (native, computed) {
            (Some(_), true) => {
                return Err(error!(
                    format!(
                        "dotted column `{col}`: `{column}` is a computed column of `{}`; \
                         this backend can't read it through the link, declare an `expr:` \
                         on this table instead",
                        hops.join(".")
                    ),
                    column = col
                ));
            }
            (Some(e), false) => e,
            (None, _) => {
                let mut outer = vec![self.table_name().to_string()];
                self.traverse_rest_generic(hops, column, &mut outer)?
            }
        };
        drop(resolving);

        let dotted = col.to_string();
        if !self.columns.contains_key(&dotted) {
            let column_def = self.data_source.create_column::<T::AnyType>(&dotted);
            self.add_column(column_def);
        }
        let wrapped: crate::table::base::ExpressionFn<T> = Arc::new(move |_| Ok(expr.clone()));
        self.expressions.insert(dotted.clone(), wrapped);
        self.imported_columns.insert(dotted.clone());
        Ok(())
    }

    /// Recursively lower a dotted implicit reference into nested correlated
    /// subqueries. One hop wraps the recursion's inner expression in the
    /// correlated target via [`select_expression`](Self::select_expression);
    /// the base case projects the final column. Used only when the backend has
    /// no native [`traversal_path_expr`](crate::prelude::TableSource::traversal_path_expr).
    ///
    /// `outer` holds the table names of the enclosing queries. A target with
    /// one of those names is read under `<name>_hop<depth>`: otherwise its
    /// join would compare the inner row with itself.
    fn traverse_rest_generic(
        &self,
        hops: &[&str],
        column: &str,
        outer: &mut Vec<String>,
    ) -> Result<Expression<T::Value>>
    where
        T: 'static,
        E: 'static,
        T::Column<T::AnyType>: Expressive<T::Value>,
        T::Select: Expressive<T::Value>,
    {
        match hops.split_first() {
            None => self.try_get_column_expr(column)?.ok_or_else(|| {
                error!(
                    "implicit reference target has no such column",
                    column = column
                )
            }),
            Some((head, tail)) => {
                let target = self.get_ref_target_erased(head)?;
                let name = target.table_name().to_string();
                let alias = outer
                    .contains(&name)
                    .then(|| format!("{name}_hop{}", outer.len()));
                let target = self.correlate_ref_target(head, target, alias.as_deref())?;
                outer.push(name);
                let inner = target.traverse_rest_generic(tail, column, outer)?;
                // The base case returns a bare column; a deeper hop returns a
                // SELECT that must be parenthesized before it can nest as a
                // scalar inside this hop's SELECT.
                let inner = if tail.is_empty() {
                    inner
                } else {
                    expr_any!("({})", (inner))
                };
                Ok(target.select_expression(inner))
            }
        }
    }

    /// Walk a chain of `has_one` hops to where it leads, erroring at build
    /// time on an unknown relation or a `has_many` hop.
    fn resolve_has_one_target(&self, hops: &[&str]) -> Result<HasOneTarget<T>>
    where
        T: 'static,
        E: 'static,
    {
        let (head, tail) = hops
            .split_first()
            .ok_or_else(|| error!("empty implicit reference path"))?;
        if self.ref_cardinality(head)? != vantage_vista::ReferenceKind::HasOne {
            return Err(error!(
                "implicit reference hop must traverse a has_one relation",
                relation = *head
            ));
        }
        let fk = self.ref_foreign_key(head)?;
        let target: Table<T, EmptyEntity> = self.get_ref_target_erased(head)?;
        let keys = self.ref_keys(head)?;
        let target_id = target.id_field_name();
        let by_link = keys.len() == 1 && keys[0].to.as_ref().is_none_or(|to| *to == target_id);
        let keyed = (!by_link).then(|| head.to_string());
        if tail.is_empty() {
            return Ok(HasOneTarget {
                table: target,
                link_fields: vec![fk],
                keyed_hop: keyed,
            });
        }
        let mut rest = target.resolve_has_one_target(tail)?;
        rest.link_fields.insert(0, fk);
        rest.keyed_hop = keyed.or(rest.keyed_hop);
        Ok(rest)
    }
}

// Constructors for tables sourced from an arbitrary query (a derived / sub-SELECT
// source). Only available to backends whose `Source` is `SelectSource<Select>`
// (the four subquery-capable SQL/SurrealDB backends). `V`/`C`/`S` are named
// explicitly rather than projected through `T` to avoid a bound-resolution cycle.
impl<T, E, V, C, S> Table<T, E>
where
    T: SelectableDataSource<V, C, Select = S>
        + TableSource<Value = V, Condition = C, Source = SelectSource<S>>,
    V: Clone + Send + Sync + 'static + From<String>,
    C: Clone + Send + Sync + 'static,
    S: Expressive<V> + Clone,
    E: Entity<V>,
{
    /// Build a read-only table whose FROM clause is `select`, exposed under
    /// `alias`. Columns/relations start empty — declare or inherit them.
    pub fn from_select(data_source: T, alias: impl Into<String>, select: S) -> Self {
        let alias = alias.into();
        let mut table = Table::new(alias.clone(), data_source);
        table.source = SelectSource::query(select, alias);
        table
    }

    /// Derive a table from an existing one: transform its select via `modifier`
    /// and use the result as the (sub-SELECT) source, inheriting the listed
    /// `columns` and `relations` plus identity/title metadata.
    ///
    /// Panics if one of `source`'s expression callbacks fails (it reads
    /// `source.select()`).
    ///
    /// `modifier` receives `source.select()` and decides flat-vs-wrapped — it
    /// may extend the query in place (joins referencing the base tables) or wrap
    /// it as a subquery (to filter/sort on a computed alias). Conditions already
    /// baked into the base select are not re-applied.
    ///
    /// Implicit references are **not** inherited: the derived table starts with
    /// no active set, and listing an imported dotted column in `columns` copies
    /// only its bare definition (no traversal expression, no read-only
    /// tracking). Re-declare traversals on the derived table if needed.
    pub fn derive_from<E2: Entity<V> + 'static>(
        source: &Table<T, E2>,
        alias: impl Into<String>,
        modifier: impl FnOnce(S) -> S,
        columns: &[&str],
        relations: &[&str],
    ) -> Self
    where
        T: 'static,
        E: 'static,
    {
        let alias = alias.into();
        let select = modifier(source.select());
        let mut table = Table::new(alias.clone(), source.data_source().clone());
        table.source = SelectSource::query(select, alias);
        table.copy_columns_from(source, Some(columns));
        table.copy_relations_from(source, Some(relations));
        table.id_field = source.id_field.clone();
        table.id_auto = source.id_auto;
        table.title_field = source.title_field.clone();
        table.title_fields = source.title_fields.clone();
        table
    }
}

impl<T, E> Table<T, E>
where
    T: SelectableDataSource<serde_json::Value, T::Condition>
        + TableSource<Value = serde_json::Value>
        + vantage_expressions::traits::datasource::ExprDataSource<serde_json::Value>,
    T::Source: SelectSeed<T::Select, serde_json::Value, T::Condition>,
    T::Value: From<String>,
    E: Entity<serde_json::Value>,
{
    /// Get count using QuerySource for serde_json::Value
    pub async fn get_count_via_query(&self) -> Result<i64> {
        self.check_read().await?;
        let count_query = self.get_count_query();
        let result = self.data_source.execute(&count_query).await?;

        // Unwrap a single-element array, e.g. `[{"count": 42}]` or `[42]`,
        // which is how SQL/Surreal count queries commonly come back.
        let result = match result.as_array().map(Vec::as_slice) {
            Some([single]) => single,
            _ => &result,
        };

        // Anything but `{"count": N}` or a bare `N` is an unexpected shape:
        // surface it rather than silently reporting zero rows.
        if let Some(count) = result.get("count").and_then(|v| v.as_i64()) {
            Ok(count)
        } else if let Some(count) = result.as_i64() {
            Ok(count)
        } else {
            Err(vantage_core::error!(
                "count query returned an unexpected result shape",
                result = result
            ))
        }
    }
}
