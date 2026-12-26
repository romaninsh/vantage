use crate::postgres::operation::PostgresOperation;
use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, error};
use vantage_dataset::Inserted;
use vantage_expressions::traits::associated_expressions::AssociatedExpression;
use vantage_expressions::traits::datasource::ExprDataSource;
use vantage_expressions::traits::expressive::ExpressiveEnum;
use vantage_expressions::{Expression, Expressive, Selectable};
use vantage_table::column::core::{Column, ColumnType};
use vantage_table::sorting::SortDirection;
use vantage_table::table::{Aggregate, Table};
use vantage_table::traits::column_like::ColumnLike as _;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{Entity, Record};
use vantage_vista::Transaction;

use crate::condition::null_safe;
use crate::declared::{is_duration, sql_coerce_fn, sql_declared_types, without_option};
use crate::postgres::PostgresDB;
use crate::postgres::statements::PostgresSelect;
use crate::postgres::types::{AnyPostgresType, PostgresType};
use crate::primitives::identifier::ident;
use crate::set_writes::{find_by_record, id_target, integer_expression_id};
use crate::table_writes::{
    InsertCheck, check_at_commit, guard_insert, guard_new_row, guard_patch, guard_replace,
    in_own_transaction, null_derived_id, read_inserted, settle_failed_derived_insert,
    settle_failed_insert, unless_unchecked, upsert_on_id,
};
use vantage_expressions::expr_any;

sql_declared_types!(sql_coerce_fn!(
    PostgresDB,
    PostgresType,
    AnyPostgresType,
    chrono::TimeDelta as "the range Vantage writes to an `interval`, \
                          a 64-bit number of microseconds (about ±106751991 days)"
));

/// Create an AnyPostgresType for an id value. If the id parses as an integer,
/// use Int8 variant so PostgreSQL doesn't complain about `integer = text`.
fn id_value(id: &str) -> AnyPostgresType {
    if let Ok(n) = id.parse::<i64>() {
        AnyPostgresType::new(n)
    } else {
        AnyPostgresType::from(id.to_string())
    }
}

/// Bind an id for a given table. Honors [`Table::with_text_id`]: a text-keyed
/// table always binds its id as text, even when it looks numeric, so an
/// all-digit id like `"121"` is not coerced to `bigint` against a `TEXT` id
/// column. An id expression binds as text unless it is declared an integer
/// ([`integer_expression_id`]). Other tables keep the integer-coercing
/// default ([`id_value`]).
pub(super) fn id_param<E>(table: &Table<PostgresDB, E>, id: &str) -> AnyPostgresType
where
    E: Entity<AnyPostgresType>,
{
    if let Some(n) = integer_expression_id(table, id) {
        AnyPostgresType::new(n)
    } else if table.id_is_text() || table.id_is_expression() {
        AnyPostgresType::from(id.to_string())
    } else {
        id_value(id)
    }
}

/// `total`, an aggregate over `column`. One over a column declared a duration
/// is one: a `BIGINT` would total to a number and text compare by its letters.
fn declared_total<E: Entity<AnyPostgresType>>(
    table: &Table<PostgresDB, E>,
    column: &Column<AnyPostgresType>,
    total: AnyPostgresType,
) -> Result<AnyPostgresType> {
    let declared = without_option(column.get_type());
    if !is_duration(declared) {
        return Ok(total);
    }
    let name = column.name();
    crate::types::read_cell(table.table_name(), name, declared, total.into_value())
        .map(AnyPostgresType::untyped)
}

/// Render a select for a read that returns rows: `FOR UPDATE` after the limit
/// when the table is locked.
fn row_query<E>(
    table: &Table<PostgresDB, E>,
    select: &PostgresSelect,
) -> Expression<AnyPostgresType>
where
    E: Entity<AnyPostgresType>,
{
    if table.is_locked() {
        Expression::new("{} FOR UPDATE", vec![ExpressiveEnum::Nested(select.expr())])
    } else {
        select.expr()
    }
}

/// The row under `id` past the table's conditions ([`SetWrites::stored_row`]).
///
/// [`SetWrites::stored_row`]: crate::set_writes::SetWrites::stored_row
pub(super) async fn stored_row<E: Entity<AnyPostgresType>>(
    db: &PostgresDB,
    table: &Table<PostgresDB, E>,
    id: &str,
) -> Result<Option<Record<AnyPostgresType>>> {
    let id_val = id_param(table, id);
    let condition = postgres_expr!("{} = {}", (id_target(table)?), id_val);
    let mut select = table.try_select()?;
    select.clear_where_conditions();
    let select = select.with_condition(condition);
    let result = db.execute(&row_query(table, &select)).await?;
    Ok(parse_rows(table, result, &table.id_field_name())?.swap_remove(id))
}

/// Parse the CBOR array result from execute() into an IndexMap of id -> Record.
/// A `json` column's JSON text reads as the map or array it holds.
fn parse_rows<E: Entity<AnyPostgresType>>(
    table: &Table<PostgresDB, E>,
    result: AnyPostgresType,
    id_field_name: &str,
) -> Result<IndexMap<String, Record<AnyPostgresType>>> {
    let arr = match result.into_value() {
        CborValue::Array(arr) => arr,
        other => {
            return Err(error!(
                "expected array result",
                details = format!("{:?}", other)
            ));
        }
    };

    let mut records = IndexMap::new();
    let mut kept = 0usize;
    for item in arr {
        let map = match item {
            CborValue::Map(map) => map,
            _ => continue,
        };

        let mut id_seen = false;
        let mut id = None;
        let mut record = Record::new();
        for (k, v) in map {
            let key = match k {
                CborValue::Text(s) => s,
                _ => continue,
            };
            if key == id_field_name {
                id_seen = true;
                // A SQL NULL id (e.g. a table whose id column has neither a
                // DEFAULT nor a sequence, so an omitted id inserts NULL) is not
                // a usable key: leave it `None` so the row is skipped rather than
                // keyed under the literal "Null" — which would also collide every
                // such row onto a single map entry.
                id = match &v {
                    CborValue::Text(s) => Some(s.clone()),
                    CborValue::Integer(i) => Some(i128::from(*i).to_string()),
                    CborValue::Float(f) => Some(f.to_string()),
                    CborValue::Null => None,
                    other => Some(format!("{other:?}")),
                };
            }
            let v = match table.columns().get(&key) {
                Some(declared) => crate::types::read_cell(
                    table.table_name(),
                    &key,
                    crate::declared::without_option(declared.get_type()),
                    v,
                )?,
                None => v,
            };
            record.insert(key, AnyPostgresType::untyped(v));
        }

        // A row that never carried the id column at all is a query-construction
        // bug worth surfacing; a present-but-NULL id is degenerate data we skip.
        if !id_seen {
            return Err(error!("row missing id field", field = id_field_name));
        }
        let Some(id) = id else { continue };
        kept += 1;
        records.insert(id, record);
    }

    // Rows are keyed BY ID, so a non-unique id column silently collapses
    // them — the caller then sees a short page and reads it as "the set
    // ended here" (a window scan stops on a short window, a grid renders a
    // gap). It is a modelling error rather than a driver error, so the read
    // still succeeds; it just stops being invisible. Query-sourced views are
    // the usual culprit: give the view a synthetic row key.
    if records.len() < kept {
        tracing::warn!(
            target: "vantage_sql",
            id_field = id_field_name,
            rows = kept,
            distinct = records.len(),
            "id column is not unique — rows sharing an id collapsed into one; \
             pages will look short and a cursor scan can end early",
        );
    }

    Ok(records)
}

/// The NULL-safe `is` / `is_not` against a value.
pub(crate) const IS_TEMPLATES: [&str; 2] = ["{} IS NOT DISTINCT FROM {}", "{} IS DISTINCT FROM {}"];

#[async_trait]
impl TableSource for PostgresDB {
    type Column<Type>
        = Column<Type>
    where
        Type: ColumnType;
    type AnyType = AnyPostgresType;
    type Value = AnyPostgresType;
    type Id = String;
    type Condition = crate::condition::PostgresCondition;
    type Source = vantage_table::source::SelectSource<crate::postgres::statements::PostgresSelect>;

    fn eq_value_condition(&self, field: &str, value: Self::Value) -> Result<Self::Condition> {
        let column: Column<AnyPostgresType> = Column::new(field);
        Ok(PostgresOperation::eq(&column, value))
    }

    fn is_value_condition(
        &self,
        field: &str,
        value: Option<Self::Value>,
        negate: bool,
    ) -> Result<Self::Condition> {
        let column: Column<AnyPostgresType> = Column::new(field);
        Ok(null_safe(column.expr(), value, IS_TEMPLATES, negate))
    }

    fn in_values_condition(
        &self,
        field: &str,
        values: Vec<Self::Value>,
    ) -> Result<Self::Condition> {
        let column: Column<AnyPostgresType> = Column::new(field);
        Ok(crate::condition::in_values(&column, &values))
    }

    fn condition_equality(&self, condition: &Self::Condition) -> Option<(String, Self::Value)> {
        vantage_table::conditions::literal_equality(&condition.0)
    }

    fn describe_condition(&self, condition: &Self::Condition) -> String {
        condition.0.preview()
    }

    fn condition_column(&self, condition: &Self::Condition) -> Option<String> {
        vantage_table::conditions::condition_column_of(&condition.0)
    }

    fn expression_condition(&self, expr: Expression<Self::Value>) -> Result<Self::Condition> {
        Ok(expr.into())
    }

    /// Of durations, over `INTERVAL`s: a number declared a duration has no
    /// such cast, so Postgres refuses it instead of adding it up.
    fn typed_aggregate(
        &self,
        duration: bool,
        value: Expression<Self::Value>,
        aggregate: impl FnOnce(Expression<Self::Value>) -> Expression<Self::Value>,
    ) -> Expression<Self::Value> {
        aggregate(if duration {
            expr_any!("({})::interval", (value))
        } else {
            value
        })
    }

    fn render_list_aggregate(
        &self,
        rows: Expression<Self::Value>,
        aggregate: &Aggregate,
        order: &[SortDirection],
    ) -> Result<Expression<Self::Value>> {
        let by = crate::list_aggregate::order_list(order);
        Ok(match aggregate {
            Aggregate::JoinConcat { separator, .. } => expr_any!(
                &format!(
                    "(SELECT COALESCE(string_agg(v::text, {{}} ORDER BY {by}), '') FROM ({{}}) AS r)"
                ),
                (AnyPostgresType::from(separator.clone())),
                (rows)
            ),
            Aggregate::JoinJson(_) => expr_any!(
                &format!(
                    "(SELECT COALESCE(json_agg(v ORDER BY {by}), '[]'::json) FROM ({{}}) AS r)"
                ),
                (rows)
            ),
            other => return Err(error!(format!("not a list aggregate: {other:?}"))),
        })
    }

    fn can_confine_writes(&self) -> bool {
        true
    }

    fn coerce_column_value<E>(
        &self,
        table: &Table<Self, E>,
        column: &str,
        value: AnyPostgresType,
    ) -> Result<AnyPostgresType>
    where
        E: Entity<AnyPostgresType>,
    {
        coerce_column(table, column, value)
    }

    fn contained_records(
        &self,
        host: &AnyPostgresType,
    ) -> Result<Option<Vec<Record<AnyPostgresType>>>> {
        crate::types::contained_records(host.value(), AnyPostgresType::untyped)
    }

    fn contained_host(
        &self,
        records: Vec<Record<AnyPostgresType>>,
        many: bool,
    ) -> Result<AnyPostgresType> {
        Ok(AnyPostgresType::untyped(crate::types::contained_host(
            records,
            many,
            AnyPostgresType::into_value,
        )))
    }

    fn transaction(&self) -> Option<Transaction> {
        self.tx.as_ref().and_then(|tx| tx.transaction())
    }

    fn without_transaction(&self) -> Self {
        Self {
            tx: None,
            ..self.clone()
        }
    }

    fn create_column<Type: ColumnType>(&self, name: &str) -> Self::Column<Type> {
        Column::new(name)
    }

    fn to_any_column<Type: ColumnType>(
        &self,
        column: Self::Column<Type>,
    ) -> Self::Column<Self::AnyType> {
        Column::from_column(column)
    }

    fn convert_any_column<Type: ColumnType>(
        &self,
        any_column: Self::Column<Self::AnyType>,
    ) -> Option<Self::Column<Type>> {
        Some(Column::from_column(any_column))
    }

    fn expr(
        &self,
        template: impl Into<String>,
        parameters: Vec<ExpressiveEnum<Self::Value>>,
    ) -> Expression<Self::Value> {
        Expression::new(template, parameters)
    }

    fn search_table_condition<E>(
        &self,
        table: &Table<Self, E>,
        search_value: &str,
    ) -> Self::Condition
    where
        E: Entity<Self::Value>,
    {
        let pattern = crate::like_pattern_str(search_value);
        let conditions: Vec<Expression<AnyPostgresType>> = table
            .search_columns()
            .into_iter()
            // Imported implicit-reference columns exist only as projection
            // aliases — a WHERE on the dotted identifier errors at fetch time.
            .filter(|col| !table.is_imported_column(col.name()))
            .map(|col| {
                let p = pattern.clone();
                let subject = crate::search_subject(table, col.name());
                // ILIKE: quicksearch is case-insensitive everywhere else
                // (SQLite LIKE folds case by default) — matching that here
                // is parity, not a liberty.
                postgres_expr!("{}::text ILIKE {} ESCAPE '$'", (subject), p)
            })
            .collect();

        // Add each branch with `or_`. The accumulator stays a group, and
        // thus the branches stay flat: `(a OR b OR c)`, not
        // `((a OR b) OR c)`. The brackets of the group keep the other
        // conditions of the table when WHERE joins them with AND.
        let mut branches = conditions.into_iter();
        let Some(first) = branches.next() else {
            // The table has no columns to search. Match no rows.
            return postgres_expr!("FALSE").into();
        };
        let Some(second) = branches.next() else {
            // One branch needs no group.
            return first.into();
        };
        let mut group = crate::primitives::or_(first, second);
        for branch in branches {
            group = group.or_(branch);
        }
        group.expr().into()
    }

    async fn list_table_values<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<IndexMap<Self::Id, Record<Self::Value>>>
    where
        E: Entity<Self::Value>,
    {
        let id_field_name = table.id_field_name();

        let select = table.try_select()?;
        let result = self.execute(&row_query(table, &select)).await?;

        parse_rows(table, result, &id_field_name)
    }

    async fn get_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
    ) -> Result<Option<Record<Self::Value>>>
    where
        E: Entity<Self::Value>,
    {
        let id_field_name = table.id_field_name();

        let condition = {
            let id_val = id_param(table, id);
            postgres_expr!("{} = {}", (id_target(table)?), id_val)
        };
        let select = table.try_select()?.with_condition(condition);
        let result = self.execute(&row_query(table, &select)).await?;

        let mut rows = parse_rows(table, result, &id_field_name)?;
        Ok(rows.swap_remove(id))
    }

    async fn get_table_some_value<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<Option<(Self::Id, Record<Self::Value>)>>
    where
        E: Entity<Self::Value>,
    {
        let id_field_name = table.id_field_name();

        let mut select = table.try_select()?;
        select.set_limit(Some(1), None);
        let result = self.execute(&row_query(table, &select)).await?;

        let mut rows = parse_rows(table, result, &id_field_name)?;
        Ok(rows.swap_remove_index(0))
    }

    async fn get_table_count<E>(&self, table: &Table<Self, E>) -> Result<i64>
    where
        E: Entity<Self::Value>,
    {
        let select = table.select_empty();
        let result = self
            .aggregate(&select, "count", postgres_expr!("*"))
            .await?;
        result.try_get::<i64>().ok_or_else(|| {
            error!(
                "get_table_count: expected i64",
                result = format!("{}", result)
            )
        })
    }

    async fn get_table_sum<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        let value = table.try_column_expr_of(column)?;
        let sum = self.aggregate(&table.select_empty(), "sum", value).await?;
        // A driver's sum of no durations is a zero one; a numeric one stays NULL.
        if *sum.value() == CborValue::Null && is_duration(column.get_type()) {
            return Ok(AnyPostgresType::new(chrono::TimeDelta::zero()));
        }
        declared_total(table, column, sum)
    }

    async fn get_table_max<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        let value = table.try_column_expr_of(column)?;
        let max = self.aggregate(&table.select_empty(), "max", value).await?;
        declared_total(table, column, max)
    }

    async fn get_table_min<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        let value = table.try_column_expr_of(column)?;
        let min = self.aggregate(&table.select_empty(), "min", value).await?;
        declared_total(table, column, min)
    }

    async fn insert_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        record: &Record<Self::Value>,
    ) -> Result<Inserted<Self::Value>>
    where
        E: Entity<Self::Value>,
    {
        let check = InsertCheck::of(self, table);
        if check.own_transaction() {
            return in_own_transaction(self, table, |db, table| async move {
                db.insert_table_value(&table, id, record).await
            })
            .await;
        }
        if let Some(existing) = guard_insert(self, table, id, record, &check).await? {
            return Ok(Inserted::Existed(existing));
        }

        let id_field_name = table.id_field_name();
        let insert = crate::postgres::statements::PostgresInsert::new(table.table_name())
            .with_record(record)
            // The explicit id param is authoritative on this path, so apply it
            // after the record — a record-carried id (e.g. one a generator hook
            // filled) must not override the id the caller asked to write.
            .with_field(&id_field_name, id_param(table, id));
        if let Err(e) = self.execute(&insert.expr()).await {
            return settle_failed_insert(self, table, id, e).await;
        }
        check_at_commit(&check, self, table, id);

        read_inserted(&check, self, table, id)
            .await?
            .map(Inserted::Created)
            .ok_or_else(|| error!("Inserted row disappeared", id = id.clone()))
    }

    async fn replace_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        record: &Record<Self::Value>,
    ) -> Result<Record<Self::Value>>
    where
        E: Entity<Self::Value>,
    {
        guard_replace(self, table, id, record).await?;

        let id_field_name = table.id_field_name();
        let insert = crate::postgres::statements::PostgresInsert::new(table.table_name())
            .with_record(record)
            // The explicit id param is authoritative on this path, so apply it
            // after the record — a record-carried id (e.g. one a generator hook
            // filled) must not override the id the caller asked to write.
            .with_field(&id_field_name, id_param(table, id));
        let upsert = upsert_on_id(insert.expr(), &id_field_name, record);
        self.execute(&upsert).await?;

        self.get_table_value(table, id)
            .await?
            .ok_or_else(|| error!("Row missing after upsert", id = id.clone()))
    }

    async fn patch_table_value<E>(
        &self,
        table: &Table<Self, E>,
        id: &Self::Id,
        partial: &Record<Self::Value>,
    ) -> Result<Record<Self::Value>>
    where
        E: Entity<Self::Value>,
    {
        guard_patch(self, table, id, partial).await?;

        let id_condition = {
            let id_val = id_param(table, id);
            postgres_expr!("{} = {}", (id_target(table)?), id_val)
        };
        let mut update = crate::postgres::statements::PostgresUpdate::new(table.table_name())
            .with_record(partial)
            .with_condition(id_condition);
        for condition in table.conditions() {
            update = update.with_condition(condition.clone());
        }
        self.execute(&update.expr()).await?;

        crate::table_writes::refetch_after_patch(self, table, id).await
    }

    async fn delete_table_value<E>(&self, table: &Table<Self, E>, id: &Self::Id) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        let id_condition = {
            let id_val = id_param(table, id);
            postgres_expr!("{} = {}", (id_target(table)?), id_val)
        };
        // A missing row, or one outside the conditions, matches nothing: Ok.
        let mut delete = crate::postgres::statements::PostgresDelete::new(table.table_name())
            .with_condition(id_condition);
        for condition in table.conditions() {
            delete = delete.with_condition(condition.clone());
        }
        self.execute(&delete.expr()).await?;
        Ok(())
    }

    async fn delete_table_all_values<E>(&self, table: &Table<Self, E>) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        // A conditioned table is a subset — see the trait's contract.
        let mut delete = crate::postgres::statements::PostgresDelete::new(table.table_name());
        for condition in table.conditions() {
            delete = delete.with_condition(condition.clone());
        }
        self.execute(&delete.expr()).await?;
        Ok(())
    }

    async fn insert_table_return_id_value<E>(
        &self,
        table: &Table<Self, E>,
        record: &Record<Self::Value>,
    ) -> Result<Self::Id>
    where
        E: Entity<Self::Value>,
    {
        let check = InsertCheck::of(self, table);
        if check.own_transaction() {
            return in_own_transaction(self, table, |db, table| async move {
                db.insert_table_return_id_value(&table, record).await
            })
            .await;
        }
        guard_new_row(self, table, record, &check).await?;
        let id_field_name = table.id_field_name();

        let insert = crate::postgres::statements::PostgresInsert::new(table.table_name())
            .with_record(record);

        let base = insert.expr();
        let returning = expr_any!("{} RETURNING {}", (base), (ident(&id_field_name)));
        let result = self.execute(&returning).await?;
        let id = parse_rows(table, result, &id_field_name).and_then(|mut rows| {
            rows.swap_remove_index(0).map(|(id, _)| id).ok_or_else(|| {
                error!(
                    "insert returned no usable id — the row's id came back NULL; \
                         does the table's id column have a DEFAULT or sequence?",
                    table = table.table_name()
                )
            })
        });
        let id = unless_unchecked(&check, table.table_name(), id)?;
        check_at_commit(&check, self, table, &id);
        Ok(id)
    }

    /// `INSERT … RETURNING (<id expression>) AS <id>`; a failed insert
    /// settles by the record.
    async fn insert_table_derived_id_value<E>(
        &self,
        table: &Table<Self, E>,
        record: &Record<Self::Value>,
    ) -> Result<(Self::Id, Inserted<Self::Value>)>
    where
        E: Entity<Self::Value>,
    {
        let check = InsertCheck::of(self, table);
        if check.own_transaction() {
            return in_own_transaction(self, table, |db, table| async move {
                db.insert_table_derived_id_value(&table, record).await
            })
            .await;
        }
        guard_new_row(self, table, record, &check).await?;
        let id_field_name = table.id_field_name();
        let insert = crate::postgres::statements::PostgresInsert::new(table.table_name())
            .with_record(record);
        // A duplicate key writes nothing instead of failing the statement,
        // which would abort an open transaction; the row holding the record
        // is then looked up.
        let returning = expr_any!(
            "{} ON CONFLICT DO NOTHING RETURNING {} AS {}",
            (insert.expr()),
            (id_target(table)?),
            (ident(&id_field_name))
        );
        let result = match self.execute(&returning).await {
            Ok(result) => result,
            Err(e) => return settle_failed_derived_insert(self, table, record, e).await,
        };
        let wrote = matches!(result.value(), CborValue::Array(rows) if !rows.is_empty());
        if !wrote {
            return find_by_record(self, table, record)
                .await?
                .map(|(id, stored)| (id, Inserted::Existed(stored)))
                .ok_or_else(|| {
                    error!(
                        format!(
                            "insert into `{}` clashes with a stored row on a unique key, \
                             one this set doesn't hold or the record doesn't single out",
                            table.table_name()
                        ),
                        table = table.table_name()
                    )
                    .mark_conflict()
                });
        }
        let id = parse_rows(table, result, &id_field_name).and_then(|mut rows| {
            rows.swap_remove_index(0)
                .map(|(id, _)| id)
                .ok_or_else(|| null_derived_id(table))
        });
        let id = unless_unchecked(&check, table.table_name(), id)?;
        check_at_commit(&check, self, table, &id);
        let stored = read_inserted(&check, self, table, &id)
            .await?
            .ok_or_else(|| error!("Inserted row disappeared", id = id.clone()))?;
        Ok((id, Inserted::Created(stored)))
    }

    fn related_in_condition<SourceE: Entity<Self::Value> + 'static>(
        &self,
        target_field: &str,
        source_table: &Table<Self, SourceE>,
        source_column: &str,
    ) -> Self::Condition
    where
        Self: Sized,
    {
        let src_col = self.create_column::<Self::AnyType>(source_column);
        let fk_values = self.column_table_values_expr(source_table, &src_col);
        let tgt_col = self.create_column::<Self::AnyType>(target_field);
        tgt_col.in_(fk_values.expr())
    }

    fn supports_traversal(&self) -> bool {
        true
    }

    fn related_correlated_condition(
        &self,
        target_table: &str,
        target_field: &str,
        source_table: &str,
        source_column: &str,
    ) -> Self::Condition {
        postgres_expr!(
            "{} = {}",
            (ident(target_field).dot_of(target_table)),
            (ident(source_column).dot_of(source_table))
        )
        .into()
    }

    fn try_related_correlated_condition(
        &self,
        target_table: &str,
        target_field: &str,
        source_table: &str,
        source_column: &str,
    ) -> Result<Self::Condition> {
        Ok(self.related_correlated_condition(
            target_table,
            target_field,
            source_table,
            source_column,
        ))
    }

    fn column_table_values_expr<'a, E, Type: ColumnType>(
        &'a self,
        table: &Table<Self, E>,
        column: &Self::Column<Type>,
    ) -> AssociatedExpression<'a, Self, Self::Value, Vec<Type>>
    where
        E: Entity<Self::Value> + 'static,
        Self: ExprDataSource<Self::Value> + Sized,
    {
        // Only this column's callback runs: an inherited rule builds this
        // subquery while its own table is being built.
        let select = table
            .try_select_only(column)
            .unwrap_or_else(|e| panic!("{e}"));

        let subquery = select.expr();
        AssociatedExpression::new(subquery, self)
    }
}
