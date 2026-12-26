use std::hash::Hash;
use std::pin::Pin;

use async_trait::async_trait;
use futures_core::Stream;
use indexmap::IndexMap;
use vantage_dataset::Inserted;
use vantage_dataset::traits::Result;
use vantage_expressions::{
    Expression, Expressive,
    traits::associated_expressions::AssociatedExpression,
    traits::datasource::{DataSource, ExprDataSource, SelectableDataSource},
    traits::expressive::ExpressiveEnum,
};
use vantage_types::{Entity, Record};
use vantage_vista::Transaction;

use crate::{
    column::core::ColumnType,
    sorting::SortDirection,
    source::SelectSeed,
    table::{Aggregate, RelationQuery, RollupOp, Table},
    traits::column_like::ColumnLike,
};

/// A declared column whose type disagrees with the type the database
/// itself declares for the stored field. A diagnostic for whoever edits the
/// table's config: writes never depend on it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaMismatch {
    pub table: String,
    pub column: String,
    /// The column's type as declared (`timestamp`, `references: client`).
    pub declared: String,
    /// The stored field's type as the database prints it.
    pub stored: String,
    /// What to change to make them agree.
    pub hint: String,
}

impl SchemaMismatch {
    pub fn new(
        table: impl Into<String>,
        column: impl Into<String>,
        declared: impl Into<String>,
        stored: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            table: table.into(),
            column: column.into(),
            declared: declared.into(),
            stored: stored.into(),
            hint: hint.into(),
        }
    }
}

/// A data source that holds tables: it names their column, value, id,
/// source and condition types, and runs `Table`'s reads and writes.
#[async_trait]
pub trait TableSource: DataSource + Clone + 'static {
    type Column<Type>: ColumnLike<Type> + Clone
    where
        Type: ColumnType;
    type AnyType: ColumnType;
    type Value: Clone + Send + Sync + 'static;
    type Id: Send + Sync + Clone + Hash + Eq + 'static;

    /// How this backend names its source. Most backends use `String`;
    /// SQL/SurrealDB backends use `SelectSource<Self::Select>` so a table can
    /// be sourced from an arbitrary sub-`SELECT`. See [`crate::source`].
    type Source: crate::traits::table_source_spec::TableSourceSpec;

    /// The condition type stored by `Table`. SQL/SurrealDB backends use
    /// `Expression<Self::Value>`; document-oriented backends like MongoDB
    /// can use a native filter type (e.g. `bson::Document`).
    type Condition: Clone + Send + Sync + 'static;

    /// Build a textual `field == value` condition.
    ///
    /// Generic UIs (e.g. CLI argument parsers) only have strings on
    /// hand, so they need a way to construct a `Self::Condition` without
    /// knowing the backend's native expression type. Backends that
    /// don't support raw text filtering can leave the default, which
    /// returns an error.
    fn eq_condition(field: &str, value: &str) -> Result<Self::Condition> {
        let _ = (field, value);
        Err(vantage_core::error!(
            "eq_condition not implemented for this TableSource"
        ))
    }

    /// Build a `field == value` condition with a typed `Self::Value`.
    ///
    /// Sibling of [`TableSource::eq_condition`] for the case where the caller already
    /// has a native-typed value in hand (e.g. `Reference::resolve_from_row`
    /// pulling a join value out of a `Record<Self::Value>`). Avoids going
    /// through string serialization and avoids the `Expression → T::Condition`
    /// coercion that some document backends only support via a panic stub.
    ///
    /// Backends that participate in row-based reference traversal override;
    /// the default returns an error so existing impls compile.
    fn eq_value_condition(&self, field: &str, value: Self::Value) -> Result<Self::Condition> {
        let _ = (field, value);
        Err(vantage_core::error!(
            "eq_value_condition not implemented for this TableSource"
        ))
    }

    /// Build a NULL-safe `field is value` condition, or its negation when
    /// `negate`: `None` is NULL (`IS NULL` / `IS NOT NULL`), and a NULL cell
    /// never equals a value. A rule's `where(col, "is", null())` comes here.
    /// The default refuses it as unsupported.
    fn is_value_condition(
        &self,
        field: &str,
        value: Option<Self::Value>,
        negate: bool,
    ) -> Result<Self::Condition> {
        let _ = (field, value, negate);
        Err(
            vantage_core::error!("is_value_condition not implemented for this TableSource")
                .mark_unsupported(),
        )
    }

    /// Build a `field IN (values)` condition from native-typed values: the
    /// list-valued sibling of [`Self::eq_value_condition`].
    /// [`Self::condition_column`] names `field` for it. An empty `values`
    /// matches no row. The default returns an error.
    fn in_values_condition(
        &self,
        field: &str,
        values: Vec<Self::Value>,
    ) -> Result<Self::Condition> {
        let _ = (field, values);
        Err(vantage_core::error!(
            "in_values_condition not implemented for this TableSource"
        ))
    }

    /// When `condition` is a literal `column = value`, return the pair.
    ///
    /// [`Table::add_condition`] registers it as a set invariant: an insert or
    /// replace through the table fills an absent column, a patch may not change
    /// it. Expression backends use [`crate::conditions::literal_equality`];
    /// document backends read their own filter shape. Default `None`: the
    /// condition still narrows, it just fills nothing.
    fn condition_equality(&self, condition: &Self::Condition) -> Option<(String, Self::Value)> {
        let _ = condition;
        None
    }

    /// `condition` as text for people, e.g. `client_id = 7`: what a log entry
    /// records for a bulk delete. Not for parsing; use
    /// [`Self::condition_column`] / [`Self::condition_equality`] in code.
    /// A part resolved only at query time renders as a placeholder.
    fn describe_condition(&self, condition: &Self::Condition) -> String {
        let _ = condition;
        "<condition>".to_string()
    }

    /// The column `condition` narrows to values, for the shapes this backend
    /// can read (`col = v`, `col IN (…)`, comparisons, `LIKE`), with a value
    /// — not a column or an arbitrary expression — on the right. `None` when
    /// it can't tell — a raw expression, a combination, a negation (`!=`,
    /// `NOT IN`, `NOT LIKE`), `col = other_col` — so a check that requires a
    /// condition on some column fails safe.
    fn condition_column(&self, condition: &Self::Condition) -> Option<String> {
        let _ = condition;
        None
    }

    /// Whether every by-id write (`insert_table_value`, `replace_table_value`,
    /// `patch_table_value`, `delete_table_value`, `insert_table_return_id_value`)
    /// honours the write contract over `table.conditions()`: it only touches
    /// rows in the set, and only leaves rows that still belong to it. A source
    /// that returns `false` is refused any by-id write through a conditioned
    /// table: `Table` refuses it with `Unsupported` before reaching the source.
    /// Default `false`.
    fn can_confine_writes(&self) -> bool {
        false
    }

    /// Coerce a reference join value into the backend's native id form.
    ///
    /// Reference traversal (`resolve_from_row`) reads the join value raw out
    /// of the parent row and uses it for both the narrowing eq-condition and
    /// the target's insert invariant. On scalar-FK backends any value compares
    /// as-is, so the default is identity. Backends with a richer id type
    /// override: SurrealDB re-tags a `"table:key"` string — a record id that
    /// round-tripped through JSON or a script — back into a record id, so the
    /// condition renders a record literal (and an inserted child stores a
    /// link), not a quoted string that matches nothing.
    fn coerce_reference_value(&self, value: Self::Value) -> Self::Value {
        value
    }

    /// `value` as this backend stores `column` of `table`: typed by the
    /// column's declared type through the backend's type system, a has-one
    /// key column as the backend's link, null as the type's "no value".
    ///
    /// `Table` calls it on every insert, replace and patch, for each key that
    /// is a declared column other than the id: after the Normalize and
    /// Populate hooks and the computed-column stripping, before the Validate
    /// hooks and the set's invariants. So values a hook sets are typed too,
    /// and invariants compare typed values. A missing key is never passed.
    ///
    /// A value that doesn't fit fails with
    /// [`ErrorKind::InvalidValue`](vantage_core::ErrorKind::InvalidValue)
    /// naming the column and the value. Must be idempotent: a value read
    /// from the store and written back comes out unchanged. Default:
    /// identity.
    fn coerce_column_value<E>(
        &self,
        table: &Table<Self, E>,
        column: &str,
        value: Self::Value,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
        Self: Sized,
    {
        let _ = (table, column);
        Ok(value)
    }

    /// The records a contained relation keeps in `host`, its host column's
    /// value: the one object of a `contains_one`, each object of a
    /// `contains_many` array. `None` for no value. `Table` reads them to merge
    /// a write into, so every value a host column stores has passed the
    /// contained table. Default: refused, so a backend that can't read them
    /// never stores a host value unchecked.
    fn contained_records(&self, host: &Self::Value) -> Result<Option<Vec<Record<Self::Value>>>> {
        let _ = host;
        Err(
            vantage_core::error!("this backend can't write a contained relation")
                .mark_unsupported(),
        )
    }

    /// The host column's value holding `records`: one object for a
    /// `contains_one` (`many` false), an array for a `contains_many`. The
    /// column's own declared type then stores it. Default: refused.
    fn contained_host(&self, records: Vec<Record<Self::Value>>, many: bool) -> Result<Self::Value> {
        let _ = (records, many);
        Err(
            vantage_core::error!("this backend can't write a contained relation")
                .mark_unsupported(),
        )
    }

    /// The transaction this datasource runs its statements on, when it is
    /// in transaction mode. Default `None`.
    fn transaction(&self) -> Option<Transaction> {
        None
    }

    /// This datasource back on its pool, for work that runs after the
    /// transaction it was in. Default: a clone.
    fn without_transaction(&self) -> Self {
        self.clone()
    }

    /// Create a new column with the given name
    fn create_column<Type: ColumnType>(&self, name: &str) -> Self::Column<Type>;

    /// Convert a typed column to type-erased column
    fn to_any_column<Type: ColumnType>(
        &self,
        column: Self::Column<Type>,
    ) -> Self::Column<Self::AnyType>;

    /// Attempt to convert a type-erased column back to typed column
    fn convert_any_column<Type: ColumnType>(
        &self,
        any_column: Self::Column<Self::AnyType>,
    ) -> Option<Self::Column<Type>>;

    /// Create an expression from a template and parameters, similar to Expression::new
    fn expr(
        &self,
        template: impl Into<String>,
        parameters: Vec<ExpressiveEnum<Self::Value>>,
    ) -> Expression<Self::Value>;

    /// Create a search condition matching `search_value` across the columns
    /// of [`Table::search_columns`]: those flagged `Searchable`, or every
    /// column when none is. A backend may leave out columns it can't filter
    /// on (dotted paths, imported columns). This is a *server-side*
    /// capability — it pushes the match down to the backend's query engine.
    ///
    /// Different vendors implement search differently:
    /// - SQL: `field LIKE '%value%'` (returns Expression)
    /// - SurrealDB: `field CONTAINS 'value'` (returns Expression)
    /// - MongoDB: `{ field: { $regex: 'value' } }` (returns MongoCondition)
    ///
    /// **Contract for backends that cannot search server-side** (e.g. CSV, redb):
    /// return a condition that yields an `ErrorKind::Unsupported` error when it is
    /// *resolved* — never a silent match-all (which leaks every row as if filtered)
    /// and never a panic. Searching loaded/in-memory data is the Lens/Diorama
    /// layer's responsibility, not the backend's.
    fn search_table_condition<E>(
        &self,
        table: &Table<Self, E>,
        search_value: &str,
    ) -> Self::Condition
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get all data from a table as Record values with IDs (for ReadableValueSet implementation)
    async fn list_table_values<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<IndexMap<Self::Id, Record<Self::Value>>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get a single record by ID as Record value (for ReadableValueSet implementation).
    ///
    /// Returns `Ok(None)` when no record exists with the given ID.
    async fn get_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
    ) -> Result<Option<Record<Self::Value>>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get some data from a table as Record value with ID (for ReadableValueSet implementation)
    async fn get_table_some_value<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<Option<(Self::Id, Record<Self::Value>)>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get count of records in the table
    async fn get_table_count<E>(&self, table: &Table<Self, E>) -> Result<i64>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get sum of a column in the table (returns native value type)
    async fn get_table_sum<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get maximum value of a column in the table (returns native value type)
    async fn get_table_max<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Get minimum value of a column in the table (returns native value type)
    async fn get_table_min<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Insert a record by ID. **Confined and idempotent:** when the id is
    /// already stored in `table.conditions()`, return `Existed` with the stored
    /// row unchanged; when it is held by a row outside the set, fail with
    /// `Conflict`; a new row must fit the conditions, else `Conflict` and
    /// nothing is stored, and is `Created` with the row as stored. A backend
    /// that confirms later returns `Accepted`. Refuse with `Unsupported` when
    /// a condition can be neither applied nor evaluated. See
    /// `WritableValueSet` for the table.
    async fn insert_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        record: &Record<Self::Value>,
    ) -> Result<Inserted<Self::Value>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Replace a record by ID, creating it when missing. **Confined and
    /// idempotent:** an id held by a row outside `table.conditions()` fails
    /// with `Conflict`; the written row must fit the conditions, else
    /// `Conflict` and nothing changes. Refuse with `Unsupported` when a
    /// condition can be neither applied nor evaluated. Write only the row with
    /// this id: a clash on another UNIQUE column must surface as an error, so
    /// no statement that updates or deletes the clashing row (`INSERT OR
    /// REPLACE`, MySQL `ON DUPLICATE KEY UPDATE`). See `WritableValueSet` for
    /// the table.
    async fn replace_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        record: &Record<Self::Value>,
    ) -> Result<Record<Self::Value>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Merge `partial` into the row with this ID. **Confined:** a missing row
    /// or one outside `table.conditions()` is `NotFound` (marked); the merged
    /// row must still fit the conditions, else `Conflict` and nothing changes.
    /// Refuse with `Unsupported` when a condition can be neither applied nor
    /// evaluated. See `WritableValueSet` for the table.
    async fn patch_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        partial: &Record<Self::Value>,
    ) -> Result<Record<Self::Value>>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Delete a record by ID. **Confined and idempotent:** delete only when the
    /// row is in `table.conditions()`; a missing row or a row outside the set
    /// is `Ok(())` (no lookup is needed — SQL: `DELETE … WHERE id = ? AND
    /// <conditions>`). Refuse with `Unsupported` when a condition can be
    /// neither applied nor evaluated. See `WritableValueSet` for the table.
    async fn delete_table_value<E>(&self, table: &Table<Self, E>, id: &Self::Id) -> Result<()>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Delete every record the table represents (for WritableValueSet).
    ///
    /// **Honour `table.conditions()`.** A conditioned table is a SUBSET, and
    /// every read path already treats it as one, so deleting it must delete
    /// that subset. An implementation that builds its statement from
    /// `table_name()` alone silently truncates the table instead — the caller
    /// narrowed to one row, and lost all of them. An unconditioned table
    /// still deletes everything, which is the only case this looks like.
    async fn delete_table_all_values<E>(&self, table: &Table<Self, E>) -> Result<()>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Insert a record under a generated ID and return it. **Confined, not
    /// retry-safe:** the record must fit `table.conditions()`, else `Conflict`
    /// and nothing is stored; a retry after a lost reply stores a second row.
    /// Refuse with `Unsupported` when a condition can be neither applied nor
    /// evaluated.
    async fn insert_table_return_id_value<E>(
        &self,
        table: &Table<Self, E>,
        record: &Record<Self::Value>,
    ) -> Result<Self::Id>
    where
        E: Entity<Self::Value>,
        Self: Sized;

    /// Insert a record into a table whose id is an expression
    /// ([`Table::id_is_expression`]) and return the id the database computed
    /// with the outcome. **Confined and retry-safe:** the row's identity is
    /// its record, so a row in the set matching every column of `record` is
    /// `Existed`; a computed id that is NULL is an error naming the table.
    /// The default refuses.
    async fn insert_table_derived_id_value<E>(
        &self,
        table: &Table<Self, E>,
        record: &Record<Self::Value>,
    ) -> Result<(Self::Id, Inserted<Self::Value>)>
    where
        E: Entity<Self::Value>,
        Self: Sized,
    {
        let _ = record;
        Err(vantage_core::error!(
            "this backend can't insert into a table whose id is an expression",
            table = table.table_name()
        )
        .mark_unsupported())
    }

    /// Stream all records from a table as (Id, Record) pairs.
    ///
    /// Default implementation wraps `list_table_values` into a stream.
    /// Backends with native streaming (e.g. REST APIs with pagination)
    /// can override this to yield records incrementally.
    #[allow(clippy::type_complexity)]
    fn stream_table_values<'a, E>(
        &'a self,
        table: &Table<Self, E>,
    ) -> Pin<Box<dyn Stream<Item = Result<(Self::Id, Record<Self::Value>)>> + Send + 'a>>
    where
        E: Entity<Self::Value> + 'a,
        Self: Sized,
    {
        let table = table.clone();
        Box::pin(async_stream::stream! {
            let records = self.list_table_values(&table).await;
            match records {
                Ok(map) => {
                    for item in map {
                        yield Ok(item);
                    }
                }
                Err(e) => yield Err(e),
            }
        })
    }

    /// Build a condition for "target_field IN (values of source_column from source_table)".
    ///
    /// Used by the relationship traversal system (`get_ref_as`) to filter
    /// a target table by foreign key values from a source table.
    ///
    /// Each backend implements this natively:
    /// - SQL backends build a subquery: `"id" IN (SELECT "bakery_id" FROM "client" WHERE ...)`
    /// - MongoDB builds a deferred `{ field: { "$in": [...] } }` document
    /// - CSV fetches values in memory and builds an IN condition
    fn related_in_condition<SourceE: Entity<Self::Value> + 'static>(
        &self,
        target_field: &str,
        source_table: &Table<Self, SourceE>,
        source_column: &str,
    ) -> Self::Condition
    where
        Self: Sized;

    /// Build a correlated condition: `target_table.target_field = source_table.source_column`.
    ///
    /// Used by `get_subquery_as` / `get_subquery_erased` for embedding correlated
    /// subqueries inside SELECT expressions (e.g.
    /// `(SELECT COUNT(*) FROM order WHERE order.client_id = client.id)`), and by
    /// the generic implicit-reference lowering. SQL and SurrealDB backends
    /// produce table-qualified equality; backends without correlated subqueries
    /// leave the default (which panics — they must also keep
    /// [`supports_traversal`](Self::supports_traversal) `false`).
    ///
    /// Callers in this crate go through
    /// [`try_related_correlated_condition`](Self::try_related_correlated_condition),
    /// whose default reaches this one when `supports_traversal` is `true`.
    fn related_correlated_condition(
        &self,
        target_table: &str,
        target_field: &str,
        source_table: &str,
        source_column: &str,
    ) -> Self::Condition {
        let _ = (target_table, target_field, source_table, source_column);
        unimplemented!("correlated subqueries not supported by this backend")
    }

    /// Fallible [`related_correlated_condition`](Self::related_correlated_condition),
    /// used by `get_subquery_as` / `get_subquery_erased` and so by roll-ups.
    ///
    /// The default calls `related_correlated_condition` on a backend that
    /// [`supports_traversal`](Self::supports_traversal) (which must override
    /// it), so a driver overriding only that one keeps working. Any other
    /// backend gets an `Unsupported` error at build time instead of a panic.
    /// A backend that traverses some other way (MongoDB's `$lookup`) overrides
    /// this one to refuse.
    fn try_related_correlated_condition(
        &self,
        target_table: &str,
        target_field: &str,
        source_table: &str,
        source_column: &str,
    ) -> Result<Self::Condition> {
        if self.supports_traversal() {
            return Ok(self.related_correlated_condition(
                target_table,
                target_field,
                source_table,
                source_column,
            ));
        }
        Err(
            vantage_core::error!("correlated subqueries aren't supported by this backend")
                .mark_unsupported(),
        )
    }

    /// The expression of roll-up column `name`: `op` over `column` of the
    /// rows `relation` (a has_many) gives for each `parent` row, narrowed by
    /// `condition`. The callback [`Table::with_rollup`] stores calls it each
    /// time a query that includes the column is built, so this is where the
    /// relation's target is built and checked ([`Table::rollup_target`]).
    ///
    /// The default is a correlated subquery built from
    /// [`Table::correlate_ref_target`] and [`Table::aggregate_query`]:
    /// `(SELECT SUM("net") FROM "line" WHERE "line"."invoice" = "invoice"."id")`.
    /// Over the parent's own table the child is read under an alias:
    /// `(SELECT COUNT(*) FROM "employee" AS "employee_rollup" WHERE
    /// "employee_rollup"."manager_id" = "employee"."id")`.
    /// A backend overrides it to render something better, or to refuse with an
    /// error.
    fn rollup_expression<E>(
        &self,
        parent: &Table<Self, E>,
        name: &str,
        relation: &str,
        op: RollupOp,
        column: Option<&str>,
        condition: Option<Self::Condition>,
    ) -> Result<Expression<Self::Value>>
    where
        E: Entity<Self::Value> + 'static,
        Self: SelectableDataSource<Self::Value, Self::Condition> + Sized + 'static,
        Self::Source: SelectSeed<
                <Self as SelectableDataSource<Self::Value, Self::Condition>>::Select,
                Self::Value,
                Self::Condition,
            >,
        <Self as SelectableDataSource<Self::Value, Self::Condition>>::Select:
            Expressive<Self::Value>,
        Self::Value: From<String>,
        Self::Column<Self::AnyType>: Expressive<Self::Value>,
    {
        let mut q = RelationQuery::new(relation);
        q.conditions.extend(condition);
        self.relation_expression(parent, Some(name), &q, &Aggregate::from_rollup(op, column)?)
    }

    /// The expression of a relation column: `aggregate` over the rows `q`
    /// gives for each `parent` row. `name` is the column being built, `None`
    /// for an expression built on its own (a filter). The callback
    /// [`Table::with_relation_column`] stores calls it each time a query that
    /// includes the column is built, so the relation's target is built here.
    ///
    /// The default is a correlated subquery over [`Table::relation_child`],
    /// rendered by [`Table::render_aggregate`]. A backend overrides it to
    /// render something better, or to refuse with an error.
    fn relation_expression<E>(
        &self,
        parent: &Table<Self, E>,
        name: Option<&str>,
        q: &RelationQuery<Self::Condition>,
        aggregate: &Aggregate,
    ) -> Result<Expression<Self::Value>>
    where
        E: Entity<Self::Value> + 'static,
        Self: SelectableDataSource<Self::Value, Self::Condition> + Sized + 'static,
        Self::Source: SelectSeed<
                <Self as SelectableDataSource<Self::Value, Self::Condition>>::Select,
                Self::Value,
                Self::Condition,
            >,
        <Self as SelectableDataSource<Self::Value, Self::Condition>>::Select:
            Expressive<Self::Value>,
        Self::Value: From<String>,
        Self::Column<Self::AnyType>: Expressive<Self::Value>,
    {
        parent
            .relation_child(name, q, aggregate)?
            .render_aggregate(q, aggregate)
    }

    /// `aggregate` (a sum, an average, a first row's value) over `value`,
    /// which is one of a column declared a duration when `duration`. A
    /// backend whose durations don't add up as they are stored overrides it.
    fn typed_aggregate(
        &self,
        duration: bool,
        value: Expression<Self::Value>,
        aggregate: impl FnOnce(Expression<Self::Value>) -> Expression<Self::Value>,
    ) -> Expression<Self::Value> {
        let _ = duration;
        aggregate(value)
    }

    /// A list aggregate over `rows`, a select projecting the value as `v`
    /// and each ordering expression as `o0`, `o1`…, already in order:
    /// [`Aggregate::JoinConcat`] as text (`""` over no rows) and
    /// [`Aggregate::JoinJson`] as a JSON array (`[]` over no rows).
    /// `order` gives the direction of each `o<n>`, for a backend that orders
    /// inside the aggregate. The default refuses.
    fn render_list_aggregate(
        &self,
        rows: Expression<Self::Value>,
        aggregate: &Aggregate,
        order: &[SortDirection],
    ) -> Result<Expression<Self::Value>> {
        let _ = (rows, order);
        Err(
            vantage_core::error!(format!("this backend can't render {aggregate:?}"))
                .mark_unsupported(),
        )
    }

    /// `expr` as a condition-typed expression, the form ordering and native
    /// filters take. The default refuses; a backend whose conditions are
    /// expressions returns it.
    fn expression_condition(&self, expr: Expression<Self::Value>) -> Result<Self::Condition> {
        let _ = expr;
        Err(
            vantage_core::error!("this backend can't use an expression as a condition")
                .mark_unsupported(),
        )
    }

    /// Whether this backend can lower a dotted active column
    /// (`"country.name"`) into its own query — a nested correlated subquery for
    /// SQL, a native idiom path for SurrealDB, `$lookup` stages for MongoDB.
    /// Backends that can build none of these (e.g. CSV, REST) leave the
    /// default `false`, and
    /// [`Table::with_active_columns`](crate::table::Table::with_active_columns)
    /// rejects dotted names against them at build time rather than at fetch time.
    fn supports_traversal(&self) -> bool {
        false
    }

    /// Build a backend-native path expression for a dotted active column,
    /// tried before the generic correlated-subquery chain.
    ///
    /// `hops` holds each traversed relation's **foreign-key/link field** (not
    /// its registry name — a relation named `owner` over a link field `client`
    /// must lower to `client.…`), and `column` the final field. The default
    /// returns `None`, so backends fall back to the generic chain built on
    /// [`related_correlated_condition`](Self::related_correlated_condition).
    /// SurrealDB overrides this to emit an idiom path (`batch.golf_course.name`,
    /// each segment escaped separately); multi-hop comes for free. The returned
    /// expression is unaliased — `select()` aliases it to the dotted name.
    fn traversal_path_expr(&self, hops: &[&str], column: &str) -> Option<Expression<Self::Value>> {
        let _ = (hops, column);
        None
    }

    /// Return an associated expression that, when resolved, yields all values
    /// of the given typed column from this table (respecting current conditions).
    ///
    /// For query-language backends, this can be a subquery expression.
    /// For simple backends (CSV), this uses a `DeferredFn` that loads data
    /// and extracts the column values at execution time.
    ///
    /// The returned `AssociatedExpression` can be:
    /// - Executed directly: `.get().await -> Result<Vec<Type>>`
    /// - Composed into expressions: used via `Expressive` trait in `in_()` conditions
    ///
    /// ```rust,ignore
    /// let fk_col = source.get_column::<String>("bakery_id").unwrap();
    /// let fk_values = source.data_source().column_table_values_expr(&source, &fk_col);
    /// // Execute: let ids = fk_values.get().await?;
    /// // Or compose: target.add_condition(target["id"].in_((fk_values)));
    /// ```
    fn column_table_values_expr<'a, E, Type: ColumnType>(
        &'a self,
        table: &Table<Self, E>,
        column: &Self::Column<Type>,
    ) -> AssociatedExpression<'a, Self, Self::Value, Vec<Type>>
    where
        E: Entity<Self::Value> + 'static,
        Self: ExprDataSource<Self::Value> + Sized;
}
