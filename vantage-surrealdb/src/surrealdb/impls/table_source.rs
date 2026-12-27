use async_trait::async_trait;
use indexmap::IndexMap;

use crate::operation::SurrealOperation;
use vantage_core::error;
use vantage_dataset::Inserted;
use vantage_dataset::traits::Result;
use vantage_expressions::traits::associated_expressions::AssociatedExpression;
use vantage_expressions::traits::datasource::ExprDataSource;
use vantage_expressions::traits::expressive::ExpressiveEnum;
use vantage_expressions::{Expression, Expressive, Selectable};
use vantage_table::column::core::{Column, ColumnType};
use vantage_table::table::{Aggregate, RelationQuery, RollupOp, Table};
use vantage_table::traits::table_source::TableSource;
use vantage_types::{Entity, Record, temporal};
use vantage_vista::Transaction;

use super::set_writes;
use crate::identifier::Identifier;
use crate::statements::delete::SurrealDelete;
use crate::statements::insert::SurrealInsert;
use crate::statements::update::SurrealUpdate;
use crate::surreal_expr;

use crate::surrealdb::SurrealDB;
use crate::surrealdb::declared::coerce_column;
use crate::surrealdb::rollup::duration_total;
use crate::thing::Thing;
use crate::types::{AnySurrealType, SurrealType};

/// Parse a CBOR map into a Record and optionally extract the ID field as a Thing.
///
/// The id field is usually a record id (`Tag(8)` or a `table:key` string),
/// but a query-sourced table may key rows by a plain scalar — a `GROUP BY
/// month` aggregate's id is the text `"2025-08"`. Those synthesize a Thing
/// under `table_name` so every row still gets an addressable id.
fn parse_cbor_row(
    map: Vec<(ciborium::Value, ciborium::Value)>,
    id_field_name: &str,
    table_name: &str,
) -> (Option<Thing>, Record<AnySurrealType>) {
    let mut fields = IndexMap::new();
    let mut thing: Option<Thing> = None;

    for (k, v) in map {
        let key = match k {
            ciborium::Value::Text(s) => s,
            _ => continue,
        };
        if key == id_field_name {
            thing = Thing::from_cbor(v.clone()).or_else(|| match &v {
                ciborium::Value::Text(s) => Some(Thing::new(table_name, s.clone())),
                ciborium::Value::Integer(i) => {
                    Some(Thing::new(table_name, i128::from(*i).to_string()))
                }
                _ => None,
            });
        }
        match AnySurrealType::from_cbor(&v) {
            Some(val) => {
                fields.insert(key, val);
            }
            None => {
                eprintln!(
                    "parse_cbor_row: dropping field '{}', unsupported CBOR: {:?}",
                    key, v
                );
            }
        }
    }

    (thing, Record::from_indexmap(fields))
}

/// The refusal for a record id whose key is an array or an object, which a
/// Vantage table can't address by a single string id.
fn compound_key_error(id: &ciborium::Value) -> Option<String> {
    let ciborium::Value::Tag(8, inner) = id else {
        return None;
    };
    let ciborium::Value::Array(parts) = inner.as_ref() else {
        return None;
    };
    let (Some(ciborium::Value::Text(table)), Some(key)) = (parts.first(), parts.get(1)) else {
        return None;
    };
    let kind = match key {
        ciborium::Value::Array(_) => "an array key",
        ciborium::Value::Map(_) => "an object key",
        _ => return None,
    };
    let shown = AnySurrealType::from_cbor(key)
        .map(|k| k.to_string())
        .unwrap_or_else(|| format!("{key:?}"));
    Some(format!(
        "list_table_values: `{table}:{shown}` has {kind}, which Vantage tables can't address"
    ))
}

/// Extract the first CBOR map from a result that may be a map or an array-of-maps.
fn extract_first_map(
    result: AnySurrealType,
) -> vantage_dataset::traits::Result<Vec<(ciborium::Value, ciborium::Value)>> {
    match result.into_value() {
        ciborium::Value::Map(m) => Ok(m),
        ciborium::Value::Array(arr) => arr
            .into_iter()
            .find_map(|v| match v {
                ciborium::Value::Map(m) => Some(m),
                _ => None,
            })
            .ok_or_else(|| error!("expected map in array result")),
        _ => Err(error!("expected map or array result")),
    }
}

/// Whether a write statement came back with no rows. SurrealDB answers both a
/// write that matched nothing and one the connection may not perform this way.
fn is_empty_result(result: &AnySurrealType) -> bool {
    matches!(result.value(), ciborium::Value::Array(arr) if arr.is_empty())
}

/// An UPDATE on a record id that came back empty: not found when the set no
/// longer holds the record, refused when it still does.
async fn ensure_row_affected<E: Entity<AnySurrealType>>(
    db: &SurrealDB,
    result: &AnySurrealType,
    table: &Table<SurrealDB, E>,
    id: &Thing,
    op: &str,
) -> Result<()> {
    if !is_empty_result(result) {
        return Ok(());
    }
    if db.get_table_value(table, id).await?.is_some() {
        return Err(set_writes::had_no_effect(
            op,
            &id.to_string(),
            table.table_name(),
        ));
    }
    Err(error!("Row not found", table = table.table_name(), id = id.clone()).mark_not_found())
}

/// The total of a duration column in the carrier form; over no rows a minimum
/// or maximum is `NONE`, as SurrealDB gives it.
fn read_total(column: &str, total: AnySurrealType) -> Result<AnySurrealType> {
    if total.value().is_null() || matches!(total.value(), ciborium::Value::Tag(6, _)) {
        return Ok(total);
    }
    match temporal::as_duration(total.value()) {
        Some(length) => Ok(AnySurrealType::from(temporal::duration(&length))),
        None => Err(error!(
            format!("the total of `{column}` is {total}, too long for a duration"),
            column = column
        )),
    }
}

/// `subject` NULL-safely equal to `value`, or not when `negate`. NULL
/// matches a missing field (`NONE`) and a stored `NULL`, which SurrealDB
/// tells apart.
pub(crate) fn null_safe(
    subject: Expression<AnySurrealType>,
    value: Option<AnySurrealType>,
    negate: bool,
) -> Expression<AnySurrealType> {
    match (value, negate) {
        (None, false) => surreal_expr!("({} = NONE OR {} = NULL)", (subject), (subject)),
        (None, true) => surreal_expr!("({} != NONE AND {} != NULL)", (subject), (subject)),
        (Some(value), false) => subject.eq(value),
        (Some(value), true) => {
            surreal_expr!("({} != {} OR {} = NONE)", (subject), value, (subject))
        }
    }
}

#[async_trait]
impl TableSource for SurrealDB {
    type Column<Type>
        = Column<Type>
    where
        Type: ColumnType;
    type AnyType = AnySurrealType;
    type Value = AnySurrealType;
    type Id = Thing;
    type Condition = vantage_expressions::Expression<Self::Value>;
    // NOTE: SurrealDB's `add_source` ignores the FROM alias, so a query-sourced
    // table renders `FROM (subquery)` and its `table_name()` (the alias) is
    // informational only — alias-qualified correlated subqueries are not wired
    // for Surreal-derived tables yet.
    type Source = vantage_table::source::SelectSource<crate::select::SurrealSelect>;

    fn eq_value_condition(&self, field: &str, value: Self::Value) -> Result<Self::Condition> {
        let column: Column<AnySurrealType> = Column::new(field);
        Ok(SurrealOperation::eq(&column, value))
    }

    fn is_value_condition(
        &self,
        field: &str,
        value: Option<Self::Value>,
        negate: bool,
    ) -> Result<Self::Condition> {
        let column: Column<AnySurrealType> = Column::new(field);
        Ok(null_safe(column.expr(), value, negate))
    }

    /// `field IN ([…])`: the values travel as one array literal.
    fn in_values_condition(
        &self,
        field: &str,
        values: Vec<Self::Value>,
    ) -> Result<Self::Condition> {
        let column: Column<AnySurrealType> = Column::new(field);
        let list = ciborium::Value::Array(values.into_iter().map(|v| v.into_value()).collect());
        Ok(SurrealOperation::in_(&column, AnySurrealType::from(list)))
    }

    /// A join value in `"table:key"` string form (a record id that
    /// round-tripped through JSON or a script) is re-tagged into a record
    /// id, so narrowing renders a record literal and inserts store a link.
    /// `Thing`'s parse requires the `table:key` shape, so a plain scalar
    /// string passes through untouched; non-text values are already native.
    fn coerce_reference_value(&self, value: Self::Value) -> Self::Value {
        if matches!(value.value(), ciborium::Value::Text(_))
            && let Some(thing) = Thing::from_cbor(value.value().clone())
        {
            return AnySurrealType::from(thing.to_cbor());
        }
        value
    }

    /// Typed by the column's declared type (see `surrealdb::declared`): date
    /// and timestamp text as datetimes, `table:key` text and bare keys on a
    /// has-one key column as record links, no value on a typed column and
    /// null on a text column as `NONE`.
    fn coerce_column_value<E>(
        &self,
        table: &Table<Self, E>,
        column: &str,
        value: AnySurrealType,
    ) -> Result<AnySurrealType>
    where
        E: Entity<AnySurrealType>,
    {
        coerce_column(table, column, value)
    }

    /// A contained record is an object; a `contains_many` host holds an
    /// array of them.
    fn contained_records(
        &self,
        host: &AnySurrealType,
    ) -> Result<Option<Vec<Record<AnySurrealType>>>> {
        use ciborium::Value as CborValue;
        let refused = || {
            error!("a contained relation's host holds an object or an array of them")
                .mark_invalid_value()
        };
        let record = |pairs: &[(CborValue, CborValue)]| -> Result<Record<AnySurrealType>> {
            pairs
                .iter()
                .map(|(k, v)| match k {
                    CborValue::Text(k) => Ok((k.clone(), AnySurrealType::from(v.clone()))),
                    _ => Err(refused()),
                })
                .collect()
        };
        // A host given as JSON text (a `json` column takes it) is parsed first.
        let parsed;
        let value = match host.value() {
            CborValue::Text(text) if text.is_empty() => return Ok(None),
            CborValue::Text(text) => match serde_json::from_str::<serde_json::Value>(text) {
                Ok(json @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
                    parsed = vantage_types::cbor_json::json_to_cbor(json);
                    &parsed
                }
                _ => return Err(refused()),
            },
            other => other,
        };
        match value {
            CborValue::Null | CborValue::Tag(6, _) => Ok(None),
            CborValue::Map(pairs) => Ok(Some(vec![record(pairs)?])),
            CborValue::Array(items) => items
                .iter()
                .map(|item| match item {
                    CborValue::Map(pairs) => record(pairs),
                    _ => Err(refused()),
                })
                .collect::<Result<Vec<_>>>()
                .map(Some),
            _ => Err(refused()),
        }
    }

    fn contained_host(
        &self,
        records: Vec<Record<AnySurrealType>>,
        many: bool,
    ) -> Result<AnySurrealType> {
        use ciborium::Value as CborValue;
        let mut maps: Vec<CborValue> = records
            .into_iter()
            .map(|record| {
                CborValue::Map(
                    record
                        .into_iter()
                        .map(|(k, v)| (CborValue::Text(k), v.into_value()))
                        .collect(),
                )
            })
            .collect();
        Ok(AnySurrealType::from(if many {
            CborValue::Array(maps)
        } else {
            maps.pop().unwrap_or(CborValue::Null)
        }))
    }

    fn condition_equality(&self, condition: &Self::Condition) -> Option<(String, Self::Value)> {
        vantage_table::conditions::literal_equality(condition)
    }

    fn describe_condition(&self, condition: &Self::Condition) -> String {
        condition.preview()
    }

    fn condition_column(&self, condition: &Self::Condition) -> Option<String> {
        vantage_table::conditions::condition_column_of(condition)
    }

    fn can_confine_writes(&self) -> bool {
        true
    }

    fn transaction(&self) -> Option<Transaction> {
        self.tx().and_then(|tx| tx.transaction())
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
    ) -> Expression<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        let parts: Vec<Expression<AnySurrealType>> = table
            .search_columns()
            .into_iter()
            // Imported implicit-reference columns exist only as projection
            // aliases; the escaped dotted identifier addresses a nonexistent
            // field and would silently never match.
            .filter(|col| !table.is_imported_column(col.name()))
            .map(|col| {
                let needle = search_value.to_lowercase();
                // A computed column's alias doesn't exist where WHERE runs,
                // so search its expression.
                let target = table
                    .get_column_expr(col.name())
                    .unwrap_or_else(|| crate::surreal_expr!("{}", (Identifier::new(col.name()))));
                crate::surreal_expr!(
                    "string::contains(string::lowercase(<string>({})), {})",
                    (target),
                    needle
                )
            })
            .collect();
        // Chaining `or_` on the group keeps it flat, `(a OR b OR c)`, and its
        // brackets keep the table's other conditions in force.
        let mut branches = parts.into_iter();
        let Some(first) = branches.next() else {
            // No columns to search: match no rows.
            return crate::surreal_expr!("false");
        };
        let Some(second) = branches.next() else {
            return first;
        };
        let mut group = first.or_(second);
        for branch in branches {
            group = group.or_(branch);
        }
        group.expr()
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
        let result = self.execute(&select.list_expr()).await?;

        let arr = result
            .into_value()
            .into_array()
            .map_err(|_| error!("list_table_values: expected array result"))?;

        let mut records = IndexMap::new();
        for item in arr {
            let map = match item {
                ciborium::Value::Map(m) => m,
                _ => continue,
            };

            let compound_key = map
                .iter()
                .find(|(k, _)| matches!(k, ciborium::Value::Text(s) if *s == id_field_name))
                .and_then(|(_, v)| compound_key_error(v));
            if let Some(message) = compound_key {
                return Err(error!(message));
            }

            let (thing, record) = parse_cbor_row(map, &id_field_name, table.table_name());
            let id = thing.ok_or_else(|| {
                error!(
                    "list_table_values: row missing id field",
                    id_field = &id_field_name
                )
            })?;
            records.insert(id, record);
        }

        Ok(records)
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

        // Narrow the table's own select rather than `SELECT * FROM ONLY <id>`
        // — the table's select projects computed `with_expression` columns
        // (e.g. record-link lookups), which a bare `*` fetch would silently
        // drop from the single-record read path. The id narrows the select,
        // not the table: a column totalling the table (`table.sum(c)`) is
        // built from the table and must not total this one record.
        let id_column: Column<AnySurrealType> = Column::new(&id_field_name);
        let mut select = table.try_select()?;
        select.add_where_condition(SurrealOperation::eq(&id_column, id.clone()));
        select.limit = Some(1);
        let result = match self.execute(&select.expr()).await {
            Ok(result) => result,
            Err(e) if set_writes::is_missing_table(&e) => return Ok(None),
            Err(e) => return Err(e),
        };

        let arr = result
            .into_value()
            .into_array()
            .map_err(|_| error!("get_table_value: expected array result"))?;

        let Some(item) = arr.into_iter().next() else {
            return Ok(None);
        };
        let map = item.into_map().map_err(|_| {
            error!(
                "get_table_value: expected map result",
                id = format!("{:?}", id)
            )
        })?;

        let (_thing, record) = parse_cbor_row(map, &id_field_name, table.table_name());
        Ok(Some(record))
    }

    async fn get_table_some_value<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<Option<(Self::Id, Record<Self::Value>)>>
    where
        E: Entity<Self::Value>,
    {
        let mut select = table.try_select()?;
        select.limit = Some(1);
        let result = self.execute(&select.expr()).await?;

        let id_field_name = table.id_field_name();

        let arr = result
            .into_value()
            .into_array()
            .map_err(|_| error!("get_table_some_value: expected array result"))?;

        let item = match arr.into_iter().next() {
            Some(item) => item,
            None => return Ok(None),
        };

        let map = match item {
            ciborium::Value::Map(m) => m,
            _ => return Ok(None),
        };

        let (thing, record) = parse_cbor_row(map, &id_field_name, table.table_name());
        match thing {
            Some(id) => Ok(Some((id, record))),
            None => Ok(None),
        }
    }

    async fn get_table_count<E>(&self, table: &Table<Self, E>) -> Result<i64>
    where
        E: Entity<Self::Value>,
    {
        let mut select = table.select_empty();
        select.order_by.clear(); // ordering is unnecessary for count
        let count_query = select.as_count();
        let result = self.execute(&count_query.expr()).await?;
        result.try_get::<i64>().ok_or_else(|| {
            vantage_core::error!("get_count: expected i64", result = format!("{}", result))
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
        if let Some(total) = duration_total(table, RollupOp::Sum, column.name())? {
            return read_total(column.name(), self.execute(&total).await?);
        }
        let mut select = table.select_empty();
        select.order_by.clear();
        let sum_query = match table.try_expression_column(column.name())? {
            Some(value) => select.as_sum(value),
            None => select.as_sum(column.clone()),
        };
        self.execute(&sum_query.expr()).await
    }

    async fn get_table_max<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        if let Some(total) = duration_total(table, RollupOp::Max, column.name())? {
            return read_total(column.name(), self.execute(&total).await?);
        }
        let mut select = table.select_empty();
        select.order_by.clear();
        let max_query = match table.try_expression_column(column.name())? {
            Some(value) => select.as_max(value),
            None => select.as_max(column.clone()),
        };
        self.execute(&max_query.expr()).await
    }

    async fn get_table_min<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        if let Some(total) = duration_total(table, RollupOp::Min, column.name())? {
            return read_total(column.name(), self.execute(&total).await?);
        }
        let mut select = table.select_empty();
        select.order_by.clear();
        let min_query = match table.try_expression_column(column.name())? {
            Some(value) => select.as_min(value),
            None => select.as_min(column.clone()),
        };
        self.execute(&min_query.expr()).await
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
        set_writes::own_id(table, id)?;
        // The `WritableDataSet::insert` contract is idempotent: a record
        // already in the set is returned untouched.
        if let Some(existing) = self.get_table_value(table, id).await? {
            return Ok(Inserted::Existed(existing));
        }
        let conditioned = table.conditions().next().is_some();
        if conditioned {
            if self.id_exists_anywhere(id).await? {
                return Err(set_writes::held_outside(table.table_name(), id));
            }
            let row = set_writes::row_with_id(table, id, record);
            if !self.row_in_set(table, &row).await? {
                return Err(set_writes::not_in_set(table.table_name(), Some(id)));
            }
        }
        let mut insert = SurrealInsert::new(table.table_name()).with_id(id.id());
        for (key, value) in record.iter() {
            insert = insert.with_any_field(key, value.clone());
        }
        let result = match self.execute(&insert.expr()).await {
            Ok(result) => result,
            Err(e) => {
                // SurrealDB's CREATE (and, since v3, INSERT too) rejects
                // duplicates, so another writer taking the id between the
                // check and the insert surfaces here: read the record back.
                // After a lost reply the row found is this call's own write.
                if let Some(stored) = self.get_table_value(table, id).await? {
                    return Ok(if e.is_unavailable() {
                        Inserted::Created(stored)
                    } else {
                        Inserted::Existed(stored)
                    });
                }
                if conditioned && self.id_exists_anywhere(id).await? {
                    return Err(set_writes::held_outside(table.table_name(), id));
                }
                return Err(self.name_flagged_refusal(table, e));
            }
        };
        if is_empty_result(&result) {
            return Err(set_writes::had_no_effect(
                "insert",
                &id.to_string(),
                table.table_name(),
            ));
        }
        let map = extract_first_map(result)?;
        let id_field = table.id_field_name();
        let (_thing, rec) = parse_cbor_row(map, &id_field, table.table_name());
        Ok(Inserted::Created(rec))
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
        set_writes::own_id(table, id)?;
        let conditioned = table.conditions().next().is_some();
        let mut in_set = false;
        if conditioned {
            in_set = self.get_table_value(table, id).await?.is_some();
            if !in_set && self.id_exists_anywhere(id).await? {
                return Err(set_writes::held_outside(table.table_name(), id));
            }
            let row = set_writes::row_with_id(table, id, record);
            if !self.row_in_set(table, &row).await? {
                return Err(set_writes::not_in_set(table.table_name(), Some(id)));
            }
        }

        // `replace` must create the row when it's missing (its documented
        // contract, and what `ActiveEntity::save` relies on). A plain `UPDATE`
        // is a no-op on a non-existent record since SurrealDB 2.0, so use
        // `UPSERT` — except for a record already in a conditioned set, where
        // the conditions on the UPDATE keep a concurrent move from slipping
        // through.
        let mut update = SurrealUpdate::new(id.clone()).content().with_record(record);
        if in_set {
            for condition in table.conditions() {
                update = update.with_condition(condition.clone());
            }
        } else {
            update = update.upsert();
        }
        let result = self
            .execute(&update.expr())
            .await
            .map_err(|e| self.name_flagged_refusal(table, e))?;
        if in_set {
            ensure_row_affected(self, &result, table, id, "replace").await?;
        } else if is_empty_result(&result) {
            // An UPSERT yields the row it wrote, existing or new.
            return Err(set_writes::had_no_effect(
                "replace",
                &id.to_string(),
                table.table_name(),
            ));
        }
        let map = extract_first_map(result)?;
        let id_field = table.id_field_name();
        let (_thing, rec) = parse_cbor_row(map, &id_field, table.table_name());
        Ok(rec)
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
        set_writes::own_id(table, id)?;
        let Some(current) = self.get_table_value(table, id).await? else {
            return Err(
                error!("Row not found", table = table.table_name(), id = id.clone())
                    .mark_not_found(),
            );
        };
        if table.conditions().next().is_some() {
            let mut merged = current;
            for (k, v) in partial.iter() {
                merged.insert(k.clone(), v.clone());
            }
            let merged = set_writes::row_with_id(table, id, &merged);
            if !self.row_in_set(table, &merged).await? {
                return Err(set_writes::patch_leaves_set(table.table_name(), id));
            }
        }
        // SET, not MERGE: MERGE folds an object into the stored one at every
        // level, so a contained host's new value would keep the fields it drops.
        let mut update = SurrealUpdate::new(id.clone()).with_record(partial);
        for condition in table.conditions() {
            update = update.with_condition(condition.clone());
        }
        let result = self
            .execute(&update.expr())
            .await
            .map_err(|e| self.name_flagged_refusal(table, e))?;
        ensure_row_affected(self, &result, table, id, "patch").await?;
        let map = extract_first_map(result)?;
        let id_field = table.id_field_name();
        let (_thing, rec) = parse_cbor_row(map, &id_field, table.table_name());
        Ok(rec)
    }

    async fn delete_table_value<E>(&self, table: &Table<Self, E>, id: &Self::Id) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        set_writes::own_id(table, id)?;
        // A missing record, or one outside the conditions, matches nothing: Ok.
        // A refused delete also comes back empty, so `RETURN BEFORE` tells the
        // two apart: nothing returned while the set still holds the record.
        let mut delete = SurrealDelete::new(id.clone()).return_before();
        for condition in table.conditions() {
            delete = delete.with_condition(condition.clone());
        }
        let result = self.execute(&delete.expr()).await?;
        if is_empty_result(&result) && self.get_table_value(table, id).await?.is_some() {
            return Err(set_writes::had_no_effect(
                "delete",
                &id.to_string(),
                table.table_name(),
            ));
        }
        Ok(())
    }

    async fn delete_table_all_values<E>(&self, table: &Table<Self, E>) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        // A conditioned table is a subset — see the trait's contract.
        let mut delete = SurrealDelete::table(table.table_name());
        for condition in table.conditions() {
            delete = delete.with_condition(condition.clone());
        }
        self.execute(&delete.expr()).await?;
        // A refused delete comes back as empty as a successful one; the set
        // must be empty afterwards.
        let remaining = match self.get_table_some_value(table).await {
            Ok(row) => row,
            Err(e) if set_writes::is_missing_table(&e) => None,
            Err(e) => return Err(e),
        };
        if remaining.is_some() {
            return Err(set_writes::delete_all_left_rows(table.table_name()));
        }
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
        if !self.row_in_set(table, record).await? {
            return Err(set_writes::not_in_set(table.table_name(), None));
        }
        let mut insert = SurrealInsert::new(table.table_name());
        for (key, value) in record.iter() {
            insert = insert.with_any_field(key, value.clone());
        }
        let base = insert.expr();
        let query = Expression::new(format!("{} RETURN id", base.template), base.parameters);
        let result = self
            .execute(&query)
            .await
            .map_err(|e| self.name_flagged_refusal(table, e))?;
        if is_empty_result(&result) {
            return Err(error!(
                format!(
                    "insert into `{}` had no effect: the connection may not create rows there",
                    table.table_name()
                ),
                table = table.table_name()
            ));
        }
        let map = extract_first_map(result)?;
        let (thing, _rec) = parse_cbor_row(map, "id", table.table_name());
        thing.ok_or_else(|| error!("insert_table_return_id_value: no id returned"))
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

    fn related_correlated_condition(
        &self,
        _target_table: &str,
        target_field: &str,
        _source_table: &str,
        source_column: &str,
    ) -> Self::Condition {
        use crate::identifier::Parent;
        crate::surreal_expr!(
            "{} = {}",
            (Identifier::new(target_field)),
            (Parent::dot(source_column))
        )
    }

    /// See the `relation` module: `<~` over a `REFERENCE` link, else a
    /// correlated `$parent` subquery; an ordered sub-select for orders,
    /// limits and lists; the record link for a has_one's field.
    fn relation_expression<E>(
        &self,
        parent: &Table<Self, E>,
        name: Option<&str>,
        q: &RelationQuery<Self::Condition>,
        aggregate: &Aggregate,
    ) -> Result<Expression<Self::Value>>
    where
        E: Entity<Self::Value> + 'static,
    {
        self.render_relation(parent, name, q, aggregate)
    }

    fn expression_condition(&self, expr: Expression<Self::Value>) -> Result<Self::Condition> {
        Ok(expr)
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

    fn supports_traversal(&self) -> bool {
        true
    }

    fn traversal_path_expr(&self, hops: &[&str], column: &str) -> Option<Expression<Self::Value>> {
        // Escape each segment on its own and join with literal dots, so
        // SurrealDB follows the record links; escaping the joined path would
        // name one ⟨a.b.c⟩ field that doesn't exist.
        let path = hops
            .iter()
            .copied()
            .chain(std::iter::once(column))
            .map(surreal_client::escape_identifier)
            .collect::<Vec<_>>()
            .join(".");
        Some(Expression::new(path, vec![]))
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
            .unwrap_or_else(|e| panic!("{e}"))
            .with_value();

        // Inlined, so the handle that runs the outer statement reads these
        // rows too: inside its transaction when it has one.
        AssociatedExpression::new(select.expr(), self)
    }
}
