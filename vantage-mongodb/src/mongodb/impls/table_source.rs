//! `TableSource` for MongoDB, with `MongoCondition` as the condition type.
//! Reads build a `MongoSelect` from the table; writes go straight to the
//! driver. Over a data source carrying a `MongoView`, reads run after the
//! view's stages and writes are refused.

use std::sync::Arc;

use async_trait::async_trait;
use bson::{Bson, doc};
use futures_util::TryStreamExt;
use indexmap::IndexMap;

use vantage_core::{Result, error};
use vantage_dataset::Inserted;
use vantage_expressions::{
    AssociatedExpression, DeferredFn, ExprDataSource, Expression, ExpressiveEnum, expr_any,
};
use vantage_table::column::core::{Column, ColumnType};
use vantage_table::table::{RollupOp, Table};
use vantage_table::traits::table_source::TableSource;
use vantage_types::{Entity, Record};

use crate::condition::{MongoCondition, RelatedRead};
use crate::id::{MongoId, eq_filter, id_variants};
use vantage_vista::Transaction;

use crate::mongodb::MongoDB;
use crate::mongodb::driver_error::driver_error;
use crate::mongodb::impls::joins::{imported_columns, join_alias_of, table_joins};
use crate::mongodb::tx::in_session;
use crate::mongodb::validation::validation_failed;
use crate::mongodb::view::undeclared_view;
use crate::select::join::{alias_index, filter_uses_joins};
use crate::select::{JoinColumn, MongoSelect};
use crate::types::cbor::refuse_durations;
use crate::types::{AnyMongoType, MongoType};

/// Convert a `bson::Document` into a `Record<AnyMongoType>`, optionally
/// extracting the `_id`. A joined column's alias is renamed back to the
/// column's dotted name.
fn doc_to_record(
    doc: bson::Document,
    joins: &[JoinColumn],
) -> (Option<MongoId>, Record<AnyMongoType>) {
    let mut fields = IndexMap::new();
    let mut id: Option<MongoId> = None;

    for (k, v) in doc {
        if k == "_id" {
            id = MongoId::from_bson(&v);
        }
        let key = match alias_index(&k).and_then(|i| joins.get(i)) {
            Some(join) => join.name.clone(),
            None => k,
        };
        fields.insert(key, AnyMongoType::untyped(v));
    }

    (id, Record::from_indexmap(fields))
}

/// A `MongoSelect` for reading `table`: its filter, ordering and paging plus
/// the join chains of its imported columns.
fn select_from_table<E: Entity<AnyMongoType>>(table: &Table<MongoDB, E>) -> Result<MongoSelect> {
    let mut select = select_base(table);
    select.joins = table_joins(table)?;
    Ok(select)
}

/// [`select_from_table`] for a read of rows. No expression column lowers into
/// a MongoDB query, so nothing else would run their callbacks: running them
/// here is what makes a column MongoDB can't compute (a roll-up) fail the
/// read that includes it.
pub(crate) fn read_select<E: Entity<AnyMongoType>>(
    table: &Table<MongoDB, E>,
) -> Result<MongoSelect> {
    table.check_expressions()?;
    select_from_table(table)
}

/// The table's filter for confining a write. Writes match stored documents
/// directly, where joined columns do not exist, so a condition on one is
/// refused rather than matching nothing. Capabilities are fixed when the
/// vista is built, so a vista narrowed this way still advertises insert,
/// update and delete; the refusal comes at write time. `db` is the handle
/// doing the write, so a deferred condition reads in its transaction.
async fn write_filter<E: Entity<AnyMongoType>>(
    db: &MongoDB,
    table: &Table<MongoDB, E>,
) -> Result<bson::Document> {
    let filter = select_base(table).build_filter(db).await?;
    if filter_uses_joins(&filter, imported_columns(table).len()) {
        return Err(error!(
            "MongoDB cannot confine a write by a condition on a joined column",
            table = table.table_name()
        )
        .mark_unsupported());
    }
    Ok(filter)
}

/// Refuse an aggregate over a joined column: the accumulator reads stored
/// fields, so it would total the dotted path instead of the joined value.
fn ensure_stored_column<E: Entity<AnyMongoType>>(
    table: &Table<MongoDB, E>,
    column: &str,
) -> Result<()> {
    if table.is_imported_column(column) {
        return Err(error!(
            "MongoDB cannot aggregate a joined column",
            table = table.table_name(),
            column = column
        )
        .mark_unsupported());
    }
    Ok(())
}

/// Build a `MongoSelect` from a `Table`'s current state (the data source's
/// view stages, conditions, ordering, pagination), without joins.
fn select_base<E: Entity<AnyMongoType>>(table: &Table<MongoDB, E>) -> MongoSelect {
    let mut select = MongoSelect::new();
    select.collection = Some(table.table_name().to_string());
    select.pre_stages = table.data_source().view_stages();

    for condition in table.conditions() {
        select.conditions.push(condition.clone());
    }

    for (cond, direction) in table.orders() {
        // An order is a document whose first key names the field; the
        // direction comes from the entry, not the document's value.
        if let MongoCondition::Doc(doc) = cond
            && let Some((key, _)) = doc.iter().next()
        {
            let dir = match direction {
                vantage_table::sorting::SortDirection::Ascending => 1,
                vantage_table::sorting::SortDirection::Descending => -1,
            };
            select.sort.push((key.to_string(), dir));
        }
    }

    if let Some(pagination) = table.pagination() {
        select.limit = Some(pagination.limit());
        select.skip = Some(pagination.skip());
    }

    // Documents are read whole, less the stored columns left inactive (a
    // vista list leaves its binary columns out this way).
    select.excluded = table
        .columns()
        .iter()
        .filter(|(name, _)| !table.is_active_column(name) && !table.is_calculated_column(name))
        .map(|(name, column)| column.alias().unwrap_or(name).to_string())
        .collect();

    select
}

/// The `ObjectId` of a two-element `$in` whose elements are the two spellings
/// of one id; `None` for any other array.
fn id_pair_object_id(pair: &[Bson]) -> Option<Bson> {
    let [a, b] = pair else {
        return None;
    };
    if id_variants(a).as_ref() != Some(b) {
        return None;
    }
    [a, b]
        .into_iter()
        .find(|v| matches!(v, Bson::ObjectId(_)))
        .cloned()
}

/// Largest total document size sent in one set-probe command, well under the
/// server's 16 MB command limit.
const PROBE_CHUNK_BYTES: usize = 8 * 1024 * 1024;

/// Split items of the given byte `sizes` into consecutive ranges whose totals
/// stay within `limit`; an item larger than `limit` gets a range of its own.
fn chunk_ranges(sizes: &[usize], limit: usize) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let (mut start, mut total) = (0, 0);
    for (i, size) in sizes.iter().enumerate() {
        if i > start && total + size > limit {
            ranges.push(start..i);
            (start, total) = (i, 0);
        }
        total += size;
    }
    if start < sizes.len() {
        ranges.push(start..sizes.len());
    }
    ranges
}

/// `{ _id: id }`, and the table's filter when it has one.
fn confined(id: &MongoId, filter: bson::Document) -> bson::Document {
    if filter.is_empty() {
        doc! { "_id": id }
    } else {
        doc! { "$and": [ { "_id": id }, filter ] }
    }
}

fn record_to_doc(record: &Record<AnyMongoType>) -> bson::Document {
    let mut d = bson::Document::new();
    for (k, v) in record.iter() {
        d.insert(k, v.value().clone());
    }
    d
}

/// Put `value` where `$set` would: a dotted key (`"address.city"`) walks
/// into sub-documents, creating them and overwriting a scalar in the way.
pub(crate) fn set_dotted(doc: &mut bson::Document, key: &str, value: Bson) {
    match key.split_once('.') {
        None => {
            doc.insert(key, value);
        }
        Some((head, rest)) => {
            let entry = doc
                .entry(head.to_string())
                .or_insert_with(|| Bson::Document(bson::Document::new()));
            if !matches!(entry, Bson::Document(_)) {
                *entry = Bson::Document(bson::Document::new());
            }
            if let Bson::Document(sub) = entry {
                set_dotted(sub, rest, value);
            }
        }
    }
}

fn is_duplicate_key(e: &mongodb::error::Error) -> bool {
    use mongodb::error::{ErrorKind, WriteFailure};
    matches!(
        &*e.kind,
        ErrorKind::Write(WriteFailure::WriteError(we)) if we.code == 11000
    )
}

/// `WriteConflict`: inside a transaction, the document is held by another one.
const WRITE_CONFLICT: i32 = 112;

/// A failed write to `collection`: an undeclared server-side view gets its
/// own unsupported error, a validator refusal names the broken rules,
/// anything else `message` with the driver's details, marked a conflict when
/// another transaction holds the document and unavailable when the server
/// could not be reached.
fn write_failed(
    e: &mongodb::error::Error,
    collection: &str,
    message: &'static str,
) -> vantage_core::VantageError {
    undeclared_view(e, collection)
        .or_else(|| validation_failed(e, collection))
        .unwrap_or_else(|| {
            let err = driver_error(message, e);
            if matches!(&*e.kind, mongodb::error::ErrorKind::Command(c) if c.code == WRITE_CONFLICT)
            {
                err.mark_conflict()
            } else {
                err
            }
        })
}

impl MongoDB {
    /// The table's filter document for confining writes; empty when the
    /// table is not narrowed. Refused when it reads a joined column.
    pub(crate) async fn set_filter<E: Entity<AnyMongoType>>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<bson::Document> {
        write_filter(self, table).await
    }

    /// The `_id`s (as `{_id: ..}` documents) of the members of `docs` that
    /// satisfy `filter`, evaluated by the server over `$documents` stages
    /// (MongoDB 5.1+). `docs` are probed in chunks so no command nears the
    /// server's command size limit. The probe reads no collection, so it runs
    /// outside any transaction.
    pub(crate) async fn docs_matching(
        &self,
        filter: &bson::Document,
        docs: &[bson::Document],
    ) -> Result<Vec<bson::Document>> {
        let sizes = docs
            .iter()
            .map(|d| bson::to_vec(d).map(|v| v.len()))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| error!("MongoDB set probe failed", details = e.to_string()))?;
        let mut matching = Vec::new();
        for range in chunk_ranges(&sizes, PROBE_CHUNK_BYTES) {
            let pipeline = vec![
                doc! { "$documents": &docs[range] },
                doc! { "$match": filter },
                doc! { "$project": { "_id": 1 } },
            ];
            let found: Vec<bson::Document> = self
                .database()
                .aggregate(pipeline)
                .await
                .map_err(|e| driver_error("MongoDB set probe failed", &e))?
                .try_collect()
                .await
                .map_err(|e| driver_error("MongoDB set probe cursor failed", &e))?;
            matching.extend(found);
        }
        Ok(matching)
    }

    /// Whether `doc` satisfies the table's filter.
    pub(crate) async fn row_in_set<E: Entity<AnyMongoType>>(
        &self,
        table: &Table<Self, E>,
        doc: &bson::Document,
    ) -> Result<bool> {
        let filter = self.set_filter(table).await?;
        if filter.is_empty() {
            return Ok(true);
        }
        Ok(!self
            .docs_matching(&filter, std::slice::from_ref(doc))
            .await?
            .is_empty())
    }
}

#[async_trait]
impl TableSource for MongoDB {
    type Column<Type>
        = Column<Type>
    where
        Type: ColumnType;
    type AnyType = AnyMongoType;
    type Value = AnyMongoType;
    type Id = MongoId;
    type Condition = MongoCondition;
    type Source = String;

    fn eq_value_condition(&self, field: &str, value: Self::Value) -> Result<Self::Condition> {
        Ok(MongoCondition::Doc(eq_filter(field, &value.to_bson())))
    }

    /// A contained record is a sub-document; a `contains_many` host holds an
    /// array of them. A host given as JSON text (a `json` column takes it) is
    /// parsed first. A refusal names the value's BSON type, not the value.
    fn contained_records(&self, host: &Self::Value) -> Result<Option<Vec<Record<Self::Value>>>> {
        let record = |doc: &bson::Document| -> Record<AnyMongoType> {
            doc.iter()
                .map(|(k, v)| (k.clone(), AnyMongoType::untyped(v.clone())))
                .collect()
        };
        let refused = |what: &str, value: &Bson| {
            error!(
                what.to_string(),
                bson_type = format!("{:?}", value.element_type())
            )
            .mark_invalid_value()
        };
        let value = match host.to_bson() {
            Bson::String(text) if text.is_empty() => return Ok(None),
            Bson::String(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(json @ (serde_json::Value::Object(_) | serde_json::Value::Array(_))) => {
                    Bson::try_from(json).map_err(|_| {
                        error!("a contained relation's host holds a document or an array of them")
                            .mark_invalid_value()
                    })?
                }
                _ => {
                    return Err(error!(
                        "a contained relation's host holds a document or an array of them"
                    )
                    .mark_invalid_value());
                }
            },
            other => other,
        };
        match value {
            Bson::Null | Bson::Undefined => Ok(None),
            Bson::Document(doc) => Ok(Some(vec![record(&doc)])),
            Bson::Array(items) => items
                .iter()
                .map(|item| match item {
                    Bson::Document(doc) => Ok(record(doc)),
                    other => Err(refused("a contained record is a document", other)),
                })
                .collect::<Result<Vec<_>>>()
                .map(Some),
            other => Err(refused(
                "a contained relation's host holds a document or an array of them",
                &other,
            )),
        }
    }

    fn contained_host(&self, records: Vec<Record<Self::Value>>, many: bool) -> Result<Self::Value> {
        let mut docs: Vec<Bson> = records
            .into_iter()
            .map(|record| Bson::Document(record_to_doc(&record)))
            .collect();
        Ok(AnyMongoType::untyped(if many {
            Bson::Array(docs)
        } else {
            docs.pop().unwrap_or(Bson::Null)
        }))
    }

    /// `{ field: { $in: [...] } }`, each id-like value in both spellings, as
    /// `eq_value_condition` matches them.
    fn in_values_condition(
        &self,
        field: &str,
        values: Vec<Self::Value>,
    ) -> Result<Self::Condition> {
        let mut listed = Vec::with_capacity(values.len());
        for value in values {
            let bson = value.to_bson();
            let alt = id_variants(&bson);
            listed.push(bson);
            listed.extend(alt);
        }
        Ok(MongoCondition::Doc(doc! { field: { "$in": listed } }))
    }

    fn describe_condition(&self, condition: &Self::Condition) -> String {
        match condition {
            MongoCondition::Doc(d) => d.to_string(),
            MongoCondition::Deferred(_) => "<deferred>".to_string(),
            MongoCondition::DeferredIn { column, .. } => format!("{column} IN <deferred>"),
            MongoCondition::And(parts) => parts
                .iter()
                .map(|c| self.describe_condition(c))
                .collect::<Vec<_>>()
                .join(" AND "),
            MongoCondition::Not(inner) => format!("NOT ({})", self.describe_condition(inner)),
        }
    }

    fn condition_column(&self, condition: &Self::Condition) -> Option<String> {
        let d = match condition {
            MongoCondition::Doc(d) => d,
            MongoCondition::DeferredIn { column, .. } => return Some(column.clone()),
            _ => return None,
        };
        if d.len() != 1 {
            return None;
        }
        let (key, value) = d.iter().next()?;
        if key.starts_with('$') {
            return None;
        }
        // Only operators that narrow to values; `$ne`, `$nin`, `$not`,
        // `$exists` and the rest read as `None`.
        const NARROWING: [&str; 8] = [
            "$eq", "$gt", "$gte", "$lt", "$lte", "$in", "$regex", "$options",
        ];
        let narrows = match value {
            Bson::Document(ops) => {
                !ops.is_empty()
                    && ops.keys().all(|op| NARROWING.contains(&op.as_str()))
                    && ops.keys().any(|op| op != "$options")
            }
            _ => true,
        };
        narrows.then(|| key.clone())
    }

    fn condition_equality(&self, condition: &Self::Condition) -> Option<(String, Self::Value)> {
        let MongoCondition::Doc(d) = condition else {
            return None;
        };
        if d.len() != 1 {
            return None;
        }
        let (k, v) = d.iter().next()?;
        if k.starts_with('$') {
            return None;
        }
        let value = match v {
            Bson::Document(inner) if inner.len() == 1 => match inner.iter().next()? {
                (op, operand) if op == "$eq" => operand.clone(),
                (op, Bson::Array(pair)) if op == "$in" => id_pair_object_id(pair)?,
                _ => return None,
            },
            Bson::Document(_) | Bson::Array(_) => return None,
            scalar => scalar.clone(),
        };
        Some((k.clone(), AnyMongoType::untyped(value)))
    }

    /// A 24-char hex string join value is written as the `ObjectId` it spells.
    /// Text surfaces (CBOR, scripts) carry ids as hex strings, so without this
    /// a child inserted into a traversed set would store its foreign key as a
    /// string and no longer match the parent's `ObjectId` `_id`. Lookups still
    /// match both spellings (see `eq_value_condition`).
    fn coerce_reference_value(&self, value: Self::Value) -> Self::Value {
        match value.to_bson() {
            hex @ Bson::String(_) => match id_variants(&hex) {
                Some(oid) => AnyMongoType::untyped(oid),
                None => value,
            },
            _ => value,
        }
    }

    fn can_confine_writes(&self) -> bool {
        self.is_stored()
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

    /// Dotted columns read through `$lookup` (see the `joins` module), except
    /// over a pipeline view. The lookup matches `localField` against
    /// `foreignField`. Correlated subqueries are not implemented:
    /// `Table::get_subquery_*` fails with `Unsupported` here
    /// (see `try_related_correlated_condition`).
    fn supports_traversal(&self) -> bool {
        self.view().is_none()
    }

    fn try_related_correlated_condition(
        &self,
        _target_table: &str,
        _target_field: &str,
        _source_table: &str,
        _source_column: &str,
    ) -> Result<Self::Condition> {
        Err(error!("correlated subqueries aren't supported on MongoDB").mark_unsupported())
    }

    /// Until someone builds it from `$lookup` + `$group`. The refusal comes
    /// when the column is read and from
    /// `Table::check_expressions`, which the vista factory runs on a load.
    fn rollup_expression<E>(
        &self,
        _parent: &Table<Self, E>,
        _name: &str,
        _relation: &str,
        _op: RollupOp,
        _column: Option<&str>,
        _condition: Option<Self::Condition>,
    ) -> Result<Expression<Self::Value>>
    where
        E: Entity<Self::Value> + 'static,
    {
        Err(error!("rollup columns aren't supported on MongoDB yet").mark_unsupported())
    }

    /// Names the path only: reads resolve an imported column's join chain
    /// from the table's references and never evaluate this expression.
    fn traversal_path_expr(&self, hops: &[&str], column: &str) -> Option<Expression<Self::Value>> {
        Some(Expression::new(
            format!("{}.{}", hops.join("."), column),
            vec![],
        ))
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
        let escaped = regex_escape(search_value);

        // Each column is searched at its stored BSON path (the alias), or at
        // its join alias when it is a joined column.
        let conditions: Vec<bson::Bson> = table
            .search_columns()
            .into_iter()
            .map(|col| {
                let field = join_alias_of(table, col.name())
                    .unwrap_or_else(|| col.alias().unwrap_or(col.name()).to_string());
                bson::Bson::Document(doc! { field: { "$regex": &escaped, "$options": "i" } })
            })
            .collect();

        if conditions.is_empty() {
            // No column to search matches nothing, as on the SQL backends.
            doc! { "_id": { "$exists": false } }.into()
        } else if conditions.len() == 1 {
            match conditions.into_iter().next().unwrap() {
                bson::Bson::Document(d) => d.into(),
                _ => unreachable!(),
            }
        } else {
            doc! { "$or": conditions }.into()
        }
    }

    async fn list_table_values<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<IndexMap<Self::Id, Record<Self::Value>>>
    where
        E: Entity<Self::Value>,
    {
        let select = read_select(table)?;
        let docs = self.read_docs(&select).await?;

        let mut records = IndexMap::new();
        for d in docs {
            let (oid, record) = doc_to_record(d, &select.joins);
            let id = oid.ok_or_else(|| error!("Document missing _id field"))?;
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
        let mut select = read_select(table)?;
        // A row is read whole, as `find_one` reads it below: a write checks
        // the stored row against the table's filter, inactive columns too.
        select.excluded.clear();
        if self.reads_pipeline(&select) {
            select.conditions.push(doc! { "_id": id }.into());
            select.sort.clear();
            (select.skip, select.limit) = (None, Some(1));
            let d = self.read_docs(&select).await?.into_iter().next();
            return Ok(d.map(|d| doc_to_record(d, &select.joins).1));
        }

        let coll = self.doc_collection(table.table_name());
        let filter = select.build_filter(self).await?;

        let Some(d) = in_session!(self, coll.find_one(confined(id, filter)))
            .map_err(|e| driver_error("MongoDB find_one failed", &e))?
        else {
            return Ok(None);
        };

        let (_oid, record) = doc_to_record(d, &[]);
        Ok(Some(record))
    }

    async fn get_table_some_value<E>(
        &self,
        table: &Table<Self, E>,
    ) -> Result<Option<(Self::Id, Record<Self::Value>)>>
    where
        E: Entity<Self::Value>,
    {
        let mut select = read_select(table)?;
        select.excluded.clear();
        if self.reads_pipeline(&select) {
            (select.skip, select.limit) = (None, Some(1));
            let d = self.read_docs(&select).await?.into_iter().next();
            return Ok(d.and_then(|d| {
                let (oid, record) = doc_to_record(d, &select.joins);
                oid.map(|id| (id, record))
            }));
        }

        let filter = select.build_filter(self).await?;
        let coll = self.doc_collection(table.table_name());

        let mut find = coll.find_one(filter);
        if let Some(sort) = select.build_sort() {
            find = find.sort(sort);
        }
        let d = in_session!(self, find).map_err(|e| driver_error("MongoDB find_one failed", &e))?;

        match d {
            Some(d) => {
                let (oid, record) = doc_to_record(d, &[]);
                Ok(oid.map(|id| (id, record)))
            }
            None => Ok(None),
        }
    }

    async fn get_table_count<E>(&self, table: &Table<Self, E>) -> Result<i64>
    where
        E: Entity<Self::Value>,
    {
        self.count_docs(&select_from_table(table)?).await
    }

    async fn get_table_sum<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        ensure_stored_column(table, column.name())?;
        let select = select_from_table(table)?;
        let val = self
            .accumulate(&select, "$sum", column.name(), Bson::Int64(0))
            .await?;
        Ok(AnyMongoType::untyped(val))
    }

    async fn get_table_max<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        ensure_stored_column(table, column.name())?;
        let select = select_from_table(table)?;
        let val = self
            .accumulate(&select, "$max", column.name(), Bson::Null)
            .await?;
        Ok(AnyMongoType::untyped(val))
    }

    async fn get_table_min<E>(
        &self,
        table: &Table<Self, E>,
        column: &Self::Column<Self::AnyType>,
    ) -> Result<Self::Value>
    where
        E: Entity<Self::Value>,
    {
        ensure_stored_column(table, column.name())?;
        let select = select_from_table(table)?;
        let val = self
            .accumulate(&select, "$min", column.name(), Bson::Null)
            .await?;
        Ok(AnyMongoType::untyped(val))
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
        self.ensure_writable(table.table_name())?;
        refuse_durations(record)?;
        let coll = self.doc_collection(table.table_name());
        let mut doc = bson::Document::new();
        doc.insert("_id", id);
        for (k, v) in record.iter() {
            doc.insert(k, v.value().clone());
        }

        if let Some(existing) = self.get_table_value(table, id).await? {
            return Ok(Inserted::Existed(existing));
        }
        let held_outside =
            || error!("Id is held outside the table's set", id = id.to_string()).mark_conflict();
        if in_session!(self, coll.find_one(doc! { "_id": id }))
            .map_err(|e| driver_error("MongoDB find_one failed", &e))?
            .is_some()
        {
            return Err(held_outside());
        }
        if !self.row_in_set(table, &doc).await? {
            return Err(error!(
                "Document does not match the table's filter",
                id = id.to_string()
            )
            .mark_conflict());
        }

        if let Err(e) = in_session!(self, coll.insert_one(doc)) {
            if !is_duplicate_key(&e) {
                return Err(write_failed(
                    &e,
                    table.table_name(),
                    "MongoDB insert_one failed",
                ));
            }
            // A concurrent insert won the race: return its row if it is ours.
            return self
                .get_table_value(table, id)
                .await?
                .map(Inserted::Existed)
                .ok_or_else(held_outside);
        }

        self.get_table_value(table, id)
            .await?
            .map(Inserted::Created)
            .ok_or_else(|| error!("Inserted row disappeared", id = id.to_string()))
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
        self.ensure_writable(table.table_name())?;
        refuse_durations(record)?;
        let coll = self.doc_collection(table.table_name());
        let table_filter = write_filter(self, table).await?;
        let mut replacement = bson::Document::new();
        for (k, v) in record.iter() {
            replacement.insert(k, v.value().clone());
        }
        let mut full = doc! { "_id": id };
        full.extend(replacement.clone());

        if self.get_table_value(table, id).await?.is_some() {
            if !self.row_in_set(table, &full).await? {
                return Err(error!(
                    "Replacement document leaves the table's set",
                    id = id.to_string()
                )
                .mark_conflict());
            }
            in_session!(
                self,
                coll.replace_one(confined(id, table_filter), replacement)
            )
            .map_err(|e| write_failed(&e, table.table_name(), "MongoDB replace_one failed"))?;
        } else {
            if in_session!(self, coll.find_one(doc! { "_id": id }))
                .map_err(|e| driver_error("MongoDB find_one failed", &e))?
                .is_some()
            {
                return Err(
                    error!("Id is held outside the table's set", id = id.to_string())
                        .mark_conflict(),
                );
            }
            if !self.row_in_set(table, &full).await? {
                return Err(error!(
                    "Document does not match the table's filter",
                    id = id.to_string()
                )
                .mark_conflict());
            }
            in_session!(self, coll.insert_one(full))
                .map_err(|e| write_failed(&e, table.table_name(), "MongoDB insert_one failed"))?;
        }

        self.get_table_value(table, id)
            .await?
            .ok_or_else(|| error!("Replaced row disappeared", id = id.to_string()))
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
        self.ensure_writable(table.table_name())?;
        refuse_durations(partial)?;
        let not_found = || error!("Record not found", id = id.to_string()).mark_not_found();
        let coll = self.doc_collection(table.table_name());
        let table_filter = write_filter(self, table).await?;
        let filter = confined(id, table_filter);

        let existing = self
            .get_table_value(table, id)
            .await?
            .ok_or_else(not_found)?;
        let mut merged = record_to_doc(&existing);
        for name in imported_columns(table) {
            merged.remove(name);
        }
        let mut set_doc = bson::Document::new();
        // A dotted key sets one leaf of a sub-document; `merged` mirrors it so
        // the set check reads the row the update stores.
        for (k, v) in partial.iter() {
            set_doc.insert(k, v.value().clone());
            set_dotted(&mut merged, k, v.value().clone());
        }
        if !self.row_in_set(table, &merged).await? {
            return Err(error!(
                "Patched document leaves the table's set",
                id = id.to_string()
            )
            .mark_conflict());
        }

        let result = in_session!(self, coll.update_one(filter, doc! { "$set": set_doc }))
            .map_err(|e| write_failed(&e, table.table_name(), "MongoDB update_one failed"))?;
        if result.matched_count == 0 {
            return Err(not_found());
        }

        self.get_table_value(table, id).await?.ok_or_else(not_found)
    }

    async fn delete_table_value<E>(&self, table: &Table<Self, E>, id: &Self::Id) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        self.ensure_writable(table.table_name())?;
        let filter = write_filter(self, table).await?;
        let coll = self.doc_collection(table.table_name());
        in_session!(self, coll.delete_one(confined(id, filter)))
            .map_err(|e| write_failed(&e, table.table_name(), "MongoDB delete_one failed"))?;
        Ok(())
    }

    async fn delete_table_all_values<E>(&self, table: &Table<Self, E>) -> Result<()>
    where
        E: Entity<Self::Value>,
    {
        self.ensure_writable(table.table_name())?;
        let filter = write_filter(self, table).await?;
        let coll = self.doc_collection(table.table_name());
        in_session!(self, coll.delete_many(filter))
            .map_err(|e| write_failed(&e, table.table_name(), "MongoDB delete_many failed"))?;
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
        self.ensure_writable(table.table_name())?;
        refuse_durations(record)?;
        let coll = self.doc_collection(table.table_name());
        let mut doc = bson::Document::new();
        for (k, v) in record.iter() {
            doc.insert(k, v.value().clone());
        }
        if !self.row_in_set(table, &doc).await? {
            return Err(error!("Document does not match the table's filter").mark_conflict());
        }

        let result = in_session!(self, coll.insert_one(doc))
            .map_err(|e| write_failed(&e, table.table_name(), "MongoDB insert_one failed"))?;

        MongoId::from_bson(&result.inserted_id)
            .ok_or_else(|| error!("MongoDB insert did not return a valid id"))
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
        let source = source_table.clone();
        let field = target_field.to_string();
        // A reference key is read under its own field name, as the vista
        // factories require; a renamed, nested or joined key is refused.
        let renamed = source_table
            .columns()
            .get(source_column)
            .and_then(|c| c.alias())
            .is_some_and(|alias| alias != source_column)
            || source_table.is_imported_column(source_column);
        let col = source_column.to_string();

        let read: RelatedRead = Arc::new(move |db: &MongoDB| {
            let source = source.clone();
            let reader = source.data_source().in_transaction_of(db);
            let col = col.clone();
            let field = field.clone();
            Box::pin(async move {
                if renamed {
                    return Err(error!(
                        "reference key must be stored under its own field name",
                        column = col
                    ));
                }
                // Build a projected query that only fetches the source column
                let mut select = select_from_table(&source)?;
                select.fields = vec![col.clone()];

                let mut values = Vec::new();
                for doc in reader.read_docs(&select).await? {
                    if let Some(v) = doc.get(&col) {
                        // Push the value itself, plus the alternate representation
                        // so `$in` matches regardless of whether the target stores
                        // this id as ObjectId or as the hex string equivalent.
                        values.push(v.clone());
                        match v {
                            Bson::ObjectId(oid) => {
                                values.push(Bson::String(oid.to_hex()));
                            }
                            Bson::String(s) => {
                                if let Ok(oid) = bson::oid::ObjectId::parse_str(s) {
                                    values.push(Bson::ObjectId(oid));
                                }
                            }
                            _ => {}
                        }
                    }
                }

                Ok(doc! { &field: { "$in": values } })
            })
        });
        MongoCondition::DeferredIn {
            column: target_field.to_string(),
            read,
        }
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
        let table_clone = table.clone();
        let col = column.name().to_string();
        let db = self.clone();

        let inner = expr_any!("{}", {
            DeferredFn::new(move || {
                let db = db.clone();
                let table = table_clone.clone();
                let col = col.clone();
                Box::pin(async move {
                    // The column named is read even where the table left it
                    // inactive, which a list would leave out.
                    let mut select = read_select(&table)?;
                    select.excluded.clear();
                    let values: Vec<AnyMongoType> = db
                        .read_docs(&select)
                        .await?
                        .into_iter()
                        .filter_map(|d| doc_to_record(d, &select.joins).1.get(&col).cloned())
                        .collect();
                    Ok(ExpressiveEnum::Scalar(AnyMongoType::new(values)))
                })
            })
        });

        let expr = expr_any!("{}", { self.defer(inner) });
        AssociatedExpression::new(expr, self)
    }
}

/// Escape regex metacharacters so a user-provided string is treated as a
/// literal substring in a `$regex` filter.
pub(crate) fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
