//! The relation vocabulary of an `expr:` script: `table`, this table with
//! the outer row correlated, and `table.ref(name)`, a related set that
//! narrows, orders and ends in an aggregate returning an expression:
//!
//! ```rhai
//! table.ref("tags").order_by("tag_name").join_json("project_tags_id")
//! table.ref("favorites").where("user_id", session.uid).exists()
//! sql::coalesce(table.column("name_de"), table.column("name_en"))
//! table.sum("litres")
//! ```
//!
//! `table.sum(c)`, `avg`, `min`, `max` and `count()` aggregate the rows the
//! list matches: its conditions and search, not its order or page.
//!
//! Each aggregate renders through [`Table::relation_expression`], so the
//! subquery is the one a Rust `with_relation_column` builds.
//!
//! A rule closure combines conditions with `or(a, b, …)` / `and(a, b, …)`
//! (1–8 arguments, or one array), and narrows the row itself with
//! `t.where(column, [op,] value)`, chained `t.where(..).where(..)` meaning
//! `and`:
//!
//! ```rhai
//! table.where(|t| or(t.where("company_id", "is", null()), t.ref("members").exists()))
//! ```

use std::fmt::{Debug, Display};

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_expressions::{
    Expression, Expressive, ExpressiveEnum, Selectable, SelectableDataSource, expr_any,
};
use vantage_rhai::rhai::{self, Dynamic, Engine};
use vantage_table::sorting::SortDirection;
use vantage_table::source::SelectSeed;
use vantage_table::table::{Aggregate, RelationQuery, Table};
use vantage_table::traits::column_like::ColumnLike as _;
use vantage_table::traits::table_source::TableSource;
use vantage_types::EmptyEntity;
use vantage_types::temporal::duration;
use vantage_vista::FilterOp;
use vantage_vista::rhai::{Null, condition_arg, register_null};

use super::RhaiExpr;
use super::convert::{friendly_type_name, rhai_err};
use crate::primitives::ConditionGroup;
use crate::primitives::identifier::{Identifier, ident};

/// `table` in an `expr:` script: the table the column belongs to.
pub struct RhaiTable<T: TableSource>(pub Table<T, EmptyEntity>);

impl<T: TableSource> Clone for RhaiTable<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: TableSource> RhaiTable<T> {
    pub fn new(table: Table<T, EmptyEntity>) -> Self {
        Self(table)
    }
}

/// `t.where(..)` inside a closure: the row conditions so far, with the table
/// they came from, so a chained `.where(..)` can resolve its column. Each
/// entry point that takes a condition turns it into an expression with
/// [`condition_expr`]; a chain renders as `and(..)` over its conditions.
pub(crate) struct RowCond<T: TableSource> {
    table: RhaiTable<T>,
    operands: Vec<Expression<T::Value>>,
}

impl<T: TableSource> Clone for RowCond<T> {
    fn clone(&self) -> Self {
        Self {
            table: self.table.clone(),
            operands: self.operands.clone(),
        }
    }
}

impl<T: TableSource> RowCond<T> {
    fn into_expr(mut self) -> RhaiExpr<T::Value> {
        if self.operands.len() == 1 {
            return RhaiExpr(self.operands.remove(0));
        }
        RhaiExpr(ConditionGroup::new("AND", self.operands).expr())
    }
}

/// A condition `value` as an expression: a query expression as it is,
/// `t.where(..)`'s result as the `and(..)` of its chain. Anything else comes
/// back unchanged.
pub(crate) fn condition_expr<T>(value: Dynamic) -> Result<RhaiExpr<T::Value>, Dynamic>
where
    T: TableSource + Send + Sync + 'static,
    T::Value: Send + Sync + 'static,
{
    if value.is::<RowCond<T>>() {
        return Ok(value.cast::<RowCond<T>>().into_expr());
    }
    if value.is::<RhaiExpr<T::Value>>() {
        return Ok(value.cast::<RhaiExpr<T::Value>>());
    }
    Err(value)
}

/// `table.ref(name)`: the rows `name` gives for the outer row, narrowed and
/// ordered so far.
pub struct RhaiRelation<T: TableSource> {
    table: Table<T, EmptyEntity>,
    q: RelationQuery<T::Condition>,
    /// Set when `name` is a contained relation: its records are read out of
    /// the outer row's JSON column, not from a table.
    contained: Option<ContainedQuery>,
}

impl<T: TableSource> Clone for RhaiRelation<T> {
    fn clone(&self) -> Self {
        Self {
            table: self.table.clone(),
            q: self.q.clone(),
            contained: self.contained.clone(),
        }
    }
}

/// `t.ref(rel)` over a contained relation: the JSON column holding its
/// records, whether that is an array of them or one, the columns a record
/// declares, those of them that are durations, and the tests on its records so
/// far.
#[derive(Clone)]
struct ContainedQuery {
    host: String,
    many: bool,
    columns: Vec<String>,
    durations: Vec<String>,
    tests: Vec<ElementTest>,
}

/// One test on a contained record: its field `column` read as text.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementTest {
    pub column: String,
    pub op: ElementOp,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElementOp {
    Eq(String),
    /// NULL-safe equality (`None` is NULL), negated when the flag is set.
    Is(Option<String>, bool),
    In(Vec<String>),
}

/// How a dialect reads the records a JSON column holds, for `t.ref(rel)`
/// over a contained relation in a closure. The default refuses.
pub trait ContainedSql: TableSource {
    /// Whether any record held at `path` inside JSON column `host` (at
    /// `host` itself when `path` is empty; an array of them when `many`,
    /// else one object) passes every test.
    fn contained_exists(
        _host: Expression<Self::Value>,
        _path: &[String],
        _many: bool,
        _tests: &[ElementTest],
    ) -> Result<Expression<Self::Value>, String> {
        Err("a contained relation can't be read in a closure on this backend".to_string())
    }
}

#[cfg(feature = "sqlite")]
impl ContainedSql for crate::sqlite::SqliteDB {}

#[cfg(feature = "mysql")]
impl ContainedSql for crate::mysql::MysqlDB {}

/// `EXISTS (SELECT 1 FROM jsonb_array_elements(<host>) e WHERE e->>'k' = $1)`:
/// a host that isn't an array (one that isn't an object, for a
/// `contains_one`) holds no records rather than failing the query.
#[cfg(feature = "postgres")]
impl ContainedSql for crate::postgres::PostgresDB {
    fn contained_exists(
        host: Expression<Self::Value>,
        path: &[String],
        many: bool,
        tests: &[ElementTest],
    ) -> Result<Expression<Self::Value>, String> {
        use crate::postgres::types::AnyPostgresType;
        use crate::primitives::json_extract::{json_extract, valid_json_key};
        if let Some(key) = path.iter().find(|k| !valid_json_key(k)) {
            return Err(format!(
                "`{key}` isn't a JSON key a contained relation may name"
            ));
        }
        let host = match path {
            [] => host,
            path => json_extract(host, path.to_vec()).as_json().expr(),
        };
        let text = |t: &str| ExpressiveEnum::Scalar(AnyPostgresType::from(t.to_string()));
        let records = if many {
            "CASE WHEN jsonb_typeof(({})::jsonb) = 'array' THEN ({})::jsonb ELSE '[]'::jsonb END"
        } else {
            "CASE WHEN jsonb_typeof(({})::jsonb) = 'object' THEN jsonb_build_array(({})::jsonb) \
             ELSE '[]'::jsonb END"
        };
        let mut wheres = Vec::new();
        for test in tests {
            if !valid_json_key(&test.column) {
                return Err(format!(
                    "`{}` isn't a JSON key a closure may read",
                    test.column
                ));
            }
            let field = format!("e ->> '{}'", test.column);
            wheres.push(match &test.op {
                ElementOp::Eq(v) => Expression::new(format!("{field} = {{}}"), vec![text(v)]),
                ElementOp::Is(None, negate) => {
                    let not = if *negate { " NOT" } else { "" };
                    Expression::new(format!("{field} IS{not} NULL"), vec![])
                }
                ElementOp::Is(Some(v), negate) => {
                    let not = if *negate { "" } else { " NOT" };
                    Expression::new(format!("{field} IS{not} DISTINCT FROM {{}}"), vec![text(v)])
                }
                ElementOp::In(values) if values.is_empty() => Expression::new("FALSE", vec![]),
                ElementOp::In(values) => {
                    let marks = vec!["{}"; values.len()].join(", ");
                    Expression::new(
                        format!("{field} IN ({marks})"),
                        values.iter().map(|v| text(v)).collect(),
                    )
                }
            });
        }
        let filter = if wheres.is_empty() {
            Expression::new("TRUE", vec![])
        } else {
            Expression::from_vec(wheres, " AND ")
        };
        Ok(Expression::new(
            format!("EXISTS (SELECT 1 FROM jsonb_array_elements({records}) e WHERE {{}})"),
            vec![
                ExpressiveEnum::Nested(host.clone()),
                ExpressiveEnum::Nested(host),
                ExpressiveEnum::Nested(filter),
            ],
        ))
    }
}

type Rhai<R> = Result<R, Box<rhai::EvalAltResult>>;
type ChildColumn<T> = (Table<T, EmptyEntity>, Expression<<T as TableSource>::Value>);

/// `value` as `op`'s, by vista's rule: `()` (an unset `session.uid`) is
/// refused, so it can't widen the set; `null()` asks for NULL and takes
/// `is` / `is_not`. Other values keep the relation's own checks.
fn condition_value(column: &str, op: FilterOp, value: Dynamic) -> Rhai<Dynamic> {
    if value.is_unit() || value.is::<Null>() {
        condition_arg(column, op, value.clone())?;
    }
    Ok(value)
}

/// Whether `table` declares `column` a duration.
fn holds_duration<T: TableSource>(table: &Table<T, EmptyEntity>, column: &str) -> bool {
    table.duration_columns().any(|name| name == column)
}

/// `value`, the expression of `column`, saying so when `table` declares it a
/// duration: MySQL has no other way to tell.
fn declared_as<T: TableSource>(
    table: &Table<T, EmptyEntity>,
    column: &str,
    value: Expression<T::Value>,
) -> Expression<T::Value> {
    #[cfg(feature = "mysql")]
    if holds_duration(table, column) {
        return crate::mysql::duration::length_any(value);
    }
    let _ = (table, column);
    value
}

/// Refuses `""` as the value of duration column `column`. Read as null it
/// would match the rows without a length.
fn refuse_blank(column: &str, value: &Dynamic) -> Rhai<()> {
    if value.as_immutable_string_ref().is_ok_and(|s| s.is_empty()) {
        return Err(rhai_err(format!(
            "where({column}): the value is empty; use null() to match NULL"
        )));
    }
    Ok(())
}

/// `value` as `column` of `table` compares it. On a duration column that is
/// the value a write would store, so `"2h"` compares as a length and a bare
/// number is refused; every other column takes the value as given.
fn cell<T>(table: &Table<T, EmptyEntity>, column: &str, value: &Dynamic) -> Rhai<T::Value>
where
    T: TableSource,
    T::Value: From<i64> + From<f64> + From<bool> + From<String> + From<CborValue>,
{
    let typed = scalar::<T::Value>(value)?;
    if !holds_duration(table, column) {
        return Ok(typed);
    }
    refuse_blank(column, value)?;
    table
        .data_source()
        .coerce_column_value(table, column, typed)
        .map_err(|e| rhai_err(e.to_string()))
}

/// A Rhai value as a cell: a scalar binds as a parameter.
fn scalar<V>(value: &Dynamic) -> Rhai<V>
where
    V: From<i64> + From<f64> + From<bool> + From<String> + From<CborValue>,
{
    if let Some(v) = value.clone().try_cast::<i64>() {
        Ok(V::from(v))
    } else if let Some(v) = value.clone().try_cast::<f64>() {
        Ok(V::from(v))
    } else if let Some(v) = value.clone().try_cast::<bool>() {
        Ok(V::from(v))
    } else if let Some(v) = value.clone().try_cast::<rhai::ImmutableString>() {
        Ok(V::from(v.to_string()))
    } else if let Some(v) = value.clone().try_cast::<String>() {
        Ok(V::from(v))
    } else if let Some(v) = value.clone().try_cast::<TimeDelta>() {
        Ok(V::from(duration(&v)))
    } else {
        Err(rhai_err(format!(
            "where(column, value) takes a scalar or a query expression, got '{}'",
            super::convert::friendly_type_name(value)
        )))
    }
}

/// A scalar Rhai value as the text a JSON field reads as (`5`, `true`).
fn scalar_text(value: &Dynamic) -> Rhai<String> {
    if let Some(v) = value.clone().try_cast::<i64>() {
        Ok(v.to_string())
    } else if let Some(v) = value.clone().try_cast::<f64>() {
        Ok(v.to_string())
    } else if let Some(v) = value.clone().try_cast::<bool>() {
        Ok(v.to_string())
    } else if let Some(v) = value.clone().try_cast::<rhai::ImmutableString>() {
        Ok(v.to_string())
    } else if let Some(v) = value.clone().try_cast::<String>() {
        Ok(v)
    } else {
        Err(rhai_err(format!(
            "a contained relation's where takes a text, number or bool, got '{}'",
            friendly_type_name(value)
        )))
    }
}

/// The values of `where(column, "in", list)` on `table`: an array of
/// scalars. `()` anywhere is refused, as for a single value.
fn in_list<T>(table: &Table<T, EmptyEntity>, column: &str, value: Dynamic) -> Rhai<Vec<T::Value>>
where
    T: TableSource,
    T::Value: From<i64> + From<f64> + From<bool> + From<String> + From<CborValue>,
{
    let value = condition_value(column, FilterOp::InSet, value)?;
    let list = value.try_cast::<rhai::Array>().ok_or_else(|| {
        rhai_err(format!(
            "where({column}, \"in\", values) needs an array of values"
        ))
    })?;
    list.into_iter()
        .map(|item| cell(table, column, &condition_value(column, FilterOp::Eq, item)?))
        .collect()
}

/// `value` as a bound parameter.
fn bound<V>(value: V) -> Expression<V> {
    Expression::new("{}", vec![ExpressiveEnum::Scalar(value)])
}

/// `column IN (values)` on `source`, over `computed` when the column is an
/// expression. No values is `FALSE`: `IN ()` isn't SQL, and an empty list
/// matches no row.
fn in_condition<T: TableSource>(
    source: &T,
    column: &str,
    computed: Option<Expression<T::Value>>,
    values: Vec<T::Value>,
) -> Rhai<T::Condition>
where
    T::Value: Clone + Send + Sync + 'static,
{
    let condition = if values.is_empty() {
        source.expression_condition(Expression::new("FALSE", vec![]))
    } else if let Some(computed) = computed {
        let items = values.into_iter().map(bound).collect();
        source.expression_condition(Expression::new(
            "({}) IN ({})",
            vec![
                ExpressiveEnum::Nested(computed),
                ExpressiveEnum::Nested(Expression::from_vec(items, ", ")),
            ],
        ))
    } else {
        source.in_values_condition(column, values)
    };
    condition.map_err(|e| rhai_err(e.to_string()))
}

/// `or(…)` / `and(…)`: `operator` over `args`, parenthesised. Every argument
/// must be a condition, checked as the rule loads: a boolean or `()` would
/// turn a branch into "every row".
fn condition_group<T>(name: &str, operator: &'static str, args: Vec<Dynamic>) -> Rhai<Dynamic>
where
    T: TableSource + Send + Sync + 'static,
    T::Value: Send + Sync + 'static,
{
    let Some(first) = args.first() else {
        return Err(rhai_err(format!("{name}() needs at least one condition")));
    };
    // A host with every dialect (`register_relation_vocab`) has one `or`,
    // registered last; the conditions say which dialect they are.
    macro_rules! dialect {
        ($t:ty) => {
            if first.is::<RhaiExpr<<$t as TableSource>::Value>>() || first.is::<RowCond<$t>>() {
                return group_of::<$t>(name, operator, args);
            }
        };
    }
    dialect!(T);
    #[cfg(feature = "sqlite")]
    dialect!(crate::sqlite::SqliteDB);
    #[cfg(feature = "postgres")]
    dialect!(crate::postgres::PostgresDB);
    #[cfg(feature = "mysql")]
    dialect!(crate::mysql::MysqlDB);
    group_of::<T>(name, operator, args)
}

fn group_of<T>(name: &str, operator: &'static str, args: Vec<Dynamic>) -> Rhai<Dynamic>
where
    T: TableSource + Send + Sync + 'static,
    T::Value: Send + Sync + 'static,
{
    let operands = args
        .into_iter()
        .enumerate()
        .map(|(n, arg)| {
            condition_expr::<T>(arg).map(|e| e.0).map_err(|arg| {
                rhai_err(format!(
                    "{name}(): argument {} is a {}, not a condition",
                    n + 1,
                    friendly_type_name(&arg)
                ))
            })
        })
        .collect::<Rhai<Vec<_>>>()?;
    Ok(Dynamic::from(RhaiExpr(
        ConditionGroup::new(operator, operands).expr(),
    )))
}

/// Register `name(a)` … `name(a, …, h)` and `name(array)` over
/// [`condition_group`].
macro_rules! register_group {
    ($engine:ident, $T:ty, $name:expr, $operator:expr) => {
        let (name, operator): (&'static str, &'static str) = ($name, $operator);
        $engine.register_fn(name, move |list: rhai::Array| {
            condition_group::<$T>(name, operator, list)
        });
        register_group!(@arity $engine, $T, name, operator; a);
        register_group!(@arity $engine, $T, name, operator; a b);
        register_group!(@arity $engine, $T, name, operator; a b c);
        register_group!(@arity $engine, $T, name, operator; a b c d);
        register_group!(@arity $engine, $T, name, operator; a b c d e);
        register_group!(@arity $engine, $T, name, operator; a b c d e f);
        register_group!(@arity $engine, $T, name, operator; a b c d e f g);
        register_group!(@arity $engine, $T, name, operator; a b c d e f g h);
    };
    (@arity $engine:ident, $T:ty, $name:ident, $operator:ident; $($arg:ident)+) => {
        $engine.register_fn($name, move |$($arg: Dynamic),+| {
            condition_group::<$T>($name, $operator, vec![$($arg),+])
        });
    };
}

impl<T> RhaiTable<T>
where
    T: TableSource,
    T::Value: From<String>
        + From<i64>
        + From<f64>
        + From<bool>
        + From<CborValue>
        + Clone
        + Send
        + Sync
        + 'static,
    T::Condition: Into<Expression<T::Value>>,
{
    /// `t.where(column, op, value)` inside a closure: a condition on the
    /// row itself, for `or()` / `and()`. `eq`, `in` and the NULL-safe
    /// `is` / `is_not`, as a rule's own `table.where` takes them.
    fn row_where(&self, column: &str, op: &str, value: Dynamic) -> Rhai<RhaiExpr<T::Value>> {
        let filter = FilterOp::parse(op)
            .filter(|f| {
                matches!(
                    f,
                    FilterOp::Eq | FilterOp::Is | FilterOp::IsNot | FilterOp::InSet
                )
            })
            .ok_or_else(|| {
                rhai_err(format!(
                    "operator \"{op}\" isn't supported in t.where (expected eq/is/is_not/in)"
                ))
            })?;
        let table = &self.0;
        let source = table.data_source();
        let computed = table
            .try_expression_column(column)
            .map_err(|e| rhai_err(e.to_string()))?;
        if computed.is_none() && !table.columns().contains_key(column) {
            return Err(rhai_err(format!(
                "t.where(\"{column}\"): `{}` has no such column",
                table.table_name()
            )));
        }
        if filter == FilterOp::InSet {
            let values = in_list(table, column, value)?;
            return Ok(RhaiExpr(
                in_condition(source, column, computed, values)?.into(),
            ));
        }
        let value = condition_value(column, filter, value)?;
        let condition = match (filter, computed) {
            (FilterOp::Eq, Some(computed)) => {
                let value = bound(cell(table, column, &value)?);
                source.expression_condition(expr_any!("({}) = {}", (computed), (value)))
            }
            (FilterOp::Eq, None) => source.eq_value_condition(column, cell(table, column, &value)?),
            (_, Some(_)) => {
                return Err(rhai_err(format!(
                    "t.where({column}): \"is\" and \"is_not\" aren't supported on an \
                     expression column"
                )));
            }
            (_, None) => {
                let value = if value.is::<Null>() {
                    None
                } else {
                    Some(cell(table, column, &value)?)
                };
                source.is_value_condition(column, value, filter == FilterOp::IsNot)
            }
        };
        condition
            .map(|c| RhaiExpr(c.into()))
            .map_err(|e| rhai_err(e.to_string()))
    }
}

impl<T> RhaiTable<T>
where
    T: SelectableDataSource<T::Value, T::Condition> + TableSource,
    T::Source: SelectSeed<T::Select, T::Value, T::Condition>,
    T::Value: From<String>,
    Identifier: Expressive<T::Value>,
{
    /// Column `name` as an expression: an expression column's expression (a
    /// nested column's JSON read, an `expr:`), else the stored column by its
    /// stored name. `None` when the table has no such column.
    fn column_expr(&self, name: &str) -> Rhai<Option<Expression<T::Value>>> {
        let computed = self
            .0
            .try_expression_column(name)
            .map_err(|e| rhai_err(e.to_string()))?;
        let stored = || {
            let column = self.0.columns().get(name)?;
            Some(ident(column.alias().unwrap_or(name)).expr())
        };
        Ok(computed
            .or_else(stored)
            .map(|expr| declared_as(&self.0, name, expr)))
    }

    /// The rows the list matches, as a select: the table's conditions, a
    /// search and access rules included, without its order and page. A
    /// window is the table with a pagination set, which would otherwise
    /// narrow a total to the page.
    fn list_select(&self) -> T::Select {
        let mut select = self.0.select_empty();
        select.clear_order_by();
        select.set_limit(None, None);
        select
    }

    /// `table.<call>(column)`: the column's expression to aggregate.
    fn list_column(&self, call: &str, column: &str) -> Rhai<Expression<T::Value>> {
        self.column_expr(column)?.ok_or_else(|| {
            rhai_err(format!(
                "table.{call}(\"{column}\"): `{}` has no column `{column}`",
                self.0.table_name()
            ))
        })
    }
}

impl<T> RhaiRelation<T>
where
    T: SelectableDataSource<T::Value, T::Condition> + TableSource + ContainedSql + 'static,
    T::Source: SelectSeed<T::Select, T::Value, T::Condition>,
    T::Select: Expressive<T::Value>,
    T::Value: From<String>
        + From<i64>
        + From<f64>
        + From<bool>
        + From<CborValue>
        + Debug
        + Display
        + 'static,
    T::Column<T::AnyType>: Expressive<T::Value>,
    Identifier: Expressive<T::Value>,
{
    fn condition(&self, expr: Expression<T::Value>) -> Rhai<T::Condition> {
        self.table
            .data_source()
            .expression_condition(expr)
            .map_err(|e| rhai_err(e.to_string()))
    }

    /// The child, and the expression of its column `column`. The column is the
    /// child's: an unknown one is an error, not a reference that SQL would
    /// resolve to the outer table's column. The child is this row's, read
    /// under the alias the relation expression gives it, so a total in an
    /// expression column is over its rows.
    fn child_column(&self, column: &str) -> Rhai<ChildColumn<T>> {
        let relation = &self.q.relation;
        let child = self
            .table
            .get_ref_target_erased(relation)
            .and_then(|child| {
                let alias = (child.table_name() == self.table.table_name())
                    .then(|| format!("{}_rollup", self.table.table_name()));
                self.table
                    .correlate_ref_target(relation, child, alias.as_deref())
            })
            .map_err(|e| rhai_err(e.to_string()))?;
        let target = child
            .try_get_column_expr(column)
            .map_err(|e| rhai_err(e.to_string()))?
            .ok_or_else(|| {
                rhai_err(format!(
                    "relation `{relation}` has no column `{column}` (table `{}`)",
                    child.table_name()
                ))
            })?;
        Ok((child, target))
    }

    /// `where(column, [op,] value)` on a contained relation: a test on its
    /// records' `column`, read as text, so `5` matches the JSON number 5. A
    /// duration column is refused with any operator and value: the same length
    /// has many spellings as text, and SQL reads some of them differently.
    fn contained_where(mut self, column: &str, op: FilterOp, value: Dynamic) -> Rhai<Self> {
        let Some(contained) = self.contained.as_mut() else {
            return Err(rhai_err("not a contained relation"));
        };
        // A record that declares no columns (one from YAML) takes any field.
        if !contained.columns.is_empty() && !contained.columns.iter().any(|c| c == column) {
            return Err(rhai_err(format!(
                "relation `{}` has no column `{column}`",
                self.q.relation
            )));
        }
        if contained.durations.iter().any(|c| c == column) {
            return Err(rhai_err(format!(
                "`{column}` is a duration inside a JSON column, which a rule can't compare by \
                 length; keep its seconds in an `int` column"
            )));
        }
        let text = |value: Dynamic| scalar_text(&condition_value(column, op, value)?);
        let op = match op {
            FilterOp::Eq => ElementOp::Eq(text(value)?),
            FilterOp::Is | FilterOp::IsNot => {
                let value = condition_value(column, op, value)?;
                let operand = if value.is::<Null>() {
                    None
                } else {
                    Some(text(value)?)
                };
                ElementOp::Is(operand, op == FilterOp::IsNot)
            }
            FilterOp::InSet => {
                let value = condition_value(column, op, value)?;
                let list = value.try_cast::<rhai::Array>().ok_or_else(|| {
                    rhai_err(format!(
                        "where({column}, \"in\", values) needs an array of values"
                    ))
                })?;
                ElementOp::In(list.into_iter().map(text).collect::<Rhai<_>>()?)
            }
            other => {
                return Err(rhai_err(format!(
                    "operator \"{}\" isn't supported in a contained relation's where \
                     (expected eq/is/is_not/in)",
                    other.key_symbol()
                )));
            }
        };
        contained.tests.push(ElementTest {
            column: column.to_string(),
            op,
        });
        Ok(self)
    }

    fn where_op(self, column: &str, op: &str, value: Dynamic) -> Rhai<Self> {
        if self.contained.is_some() {
            let filter = FilterOp::parse(op)
                .ok_or_else(|| rhai_err(format!("unknown operator \"{op}\"")))?;
            return self.contained_where(column, filter, value);
        }
        match FilterOp::parse(op) {
            Some(FilterOp::Eq) => self.where_eq(column, value),
            Some(op @ (FilterOp::Is | FilterOp::IsNot)) => {
                self.where_is(column, value, op == FilterOp::IsNot)
            }
            Some(FilterOp::InSet) => self.where_in(column, value),
            _ => Err(rhai_err(format!(
                "operator \"{op}\" isn't supported in a relation's where \
                 (expected eq/is/is_not/in)"
            ))),
        }
    }

    /// `where(column, "in", list)`; on an expression column, its expression.
    fn where_in(mut self, column: &str, value: Dynamic) -> Rhai<Self> {
        let (child, target) = self.child_column(column)?;
        let computed = child.is_calculated_column(column);
        let values = in_list(&child, column, value)?;
        let condition = in_condition(
            self.table.data_source(),
            column,
            computed.then_some(target),
            values,
        )?;
        self.q.conditions.push(condition);
        Ok(self)
    }

    /// `where(column, "is" | "is_not", value)`: NULL-safe, `null()` being
    /// NULL.
    fn where_is(mut self, column: &str, value: Dynamic, negate: bool) -> Rhai<Self> {
        let op = if negate {
            FilterOp::IsNot
        } else {
            FilterOp::Is
        };
        let value = condition_value(column, op, value)?;
        let (child, _) = self.child_column(column)?;
        if child.is_calculated_column(column) {
            return Err(rhai_err(format!(
                "where({column}): \"is\" and \"is_not\" aren't supported on an expression column \
                 in a relation"
            )));
        }
        let value = if value.is::<Null>() {
            None
        } else {
            Some(cell(&child, column, &value)?)
        };
        let condition = self
            .table
            .data_source()
            .is_value_condition(column, value, negate)
            .map_err(|e| rhai_err(e.to_string()))?;
        self.q.conditions.push(condition);
        Ok(self)
    }

    fn where_eq(mut self, column: &str, value: Dynamic) -> Rhai<Self> {
        if self.contained.is_some() {
            return self.contained_where(column, FilterOp::Eq, value);
        }
        let value = condition_value(column, FilterOp::Eq, value)?;
        let (child, target) = self.child_column(column)?;
        let computed = child.is_calculated_column(column);
        let condition = match (value.clone().try_cast::<RhaiExpr<T::Value>>(), computed) {
            (Some(e), false) => {
                let stored = declared_as(&child, column, ident(column).expr());
                self.condition(expr_any!("{} = ({})", (stored), (e.0)))?
            }
            (Some(e), true) => self.condition(expr_any!("({}) = ({})", (target), (e.0)))?,
            (None, false) => self
                .table
                .data_source()
                .eq_value_condition(column, cell(&child, column, &value)?)
                .map_err(|e| rhai_err(e.to_string()))?,
            (None, true) => {
                let value = bound(cell(&child, column, &value)?);
                self.condition(expr_any!("({}) = {}", (target), (value)))?
            }
        };
        self.q.conditions.push(condition);
        Ok(self)
    }

    fn where_expr(mut self, condition: RhaiExpr<T::Value>) -> Rhai<Self> {
        self.not_contained("where(<expression>)")?;
        let condition = self.condition(condition.0)?;
        self.q.conditions.push(condition);
        Ok(self)
    }

    fn order_by(mut self, column: &str, direction: &str) -> Rhai<Self> {
        self.not_contained("order_by")?;
        let direction = match direction.to_lowercase().as_str() {
            "asc" => SortDirection::Ascending,
            "desc" => SortDirection::Descending,
            other => {
                return Err(rhai_err(format!(
                    "order_by direction must be 'asc' or 'desc', got '{other}'"
                )));
            }
        };
        self.q.order.push((column.to_string(), direction));
        Ok(self)
    }

    fn limit(mut self, limit: i64) -> Rhai<Self> {
        self.not_contained("limit")?;
        if limit < 0 {
            return Err(rhai_err(format!("limit must be 0 or more, got {limit}")));
        }
        self.q.limit = Some(limit);
        Ok(self)
    }

    /// A contained relation takes `where` and `exists()` only.
    fn not_contained(&self, verb: &str) -> Rhai<()> {
        match self.contained {
            Some(_) => Err(rhai_err(format!(
                "`{verb}` isn't supported on contained relation `{}`; it takes `where` and \
                 `exists()`",
                self.q.relation
            ))),
            None => Ok(()),
        }
    }

    fn aggregate(&self, aggregate: Aggregate) -> Rhai<RhaiExpr<T::Value>> {
        if let Some(contained) = &self.contained {
            if !matches!(aggregate, Aggregate::Exists) {
                self.not_contained("an aggregate other than exists()")?;
            }
            // `payload.tags`: the column `payload`, then the path in it.
            let mut segments = contained.host.split('.');
            let root = segments.next().unwrap_or_default();
            let path: Vec<String> = segments.map(str::to_string).collect();
            let host = self
                .table
                .columns()
                .get(root)
                .map(|c| ident(c.alias().unwrap_or(root)).expr())
                .ok_or_else(|| {
                    rhai_err(format!(
                        "contained relation `{}` is held in `{}`, which isn't a column",
                        self.q.relation, contained.host
                    ))
                })?;
            return T::contained_exists(host, &path, contained.many, &contained.tests)
                .map(RhaiExpr)
                .map_err(rhai_err);
        }
        self.table
            .relation_expression(&self.q, &aggregate)
            .map(RhaiExpr)
            .map_err(|e| rhai_err(e.to_string()))
    }
}

/// Register `ref()`, `where()`, `column()` and the list aggregates on
/// [`RhaiTable`], the narrowing methods and aggregates on [`RhaiRelation`],
/// and `or()` / `and()`, for backend `T`.
pub fn register_relations<T>(engine: &mut Engine)
where
    T: SelectableDataSource<T::Value, T::Condition>
        + TableSource
        + ContainedSql
        + Send
        + Sync
        + 'static,
    T::Source: SelectSeed<T::Select, T::Value, T::Condition>,
    T::Select: Expressive<T::Value>,
    T::Value: From<String>
        + From<i64>
        + From<f64>
        + From<bool>
        + From<CborValue>
        + Debug
        + Display
        + Send
        + Sync,
    T::Condition: Into<Expression<T::Value>> + Send + Sync,
    T::Column<T::AnyType>: Expressive<T::Value>,
    Identifier: Expressive<T::Value>,
{
    type Rel<T> = RhaiRelation<T>;
    type Ex<T> = RhaiExpr<<T as TableSource>::Value>;

    engine.register_type_with_name::<RhaiTable<T>>("Table");
    engine.register_type_with_name::<Rel<T>>("Relation");
    register_null(engine);

    engine.register_fn("ref", |t: &mut RhaiTable<T>, name: &str| -> Rhai<Rel<T>> {
        let contained = t.0.contained_relation(name).map(|rel| {
            let target = rel.build_target(t.0.data_source().clone());
            ContainedQuery {
                host: rel.host_column().to_string(),
                many: rel.kind() == vantage_vista::ReferenceKind::ContainsMany,
                columns: target.columns().keys().cloned().collect(),
                durations: target.duration_columns().map(str::to_string).collect(),
                tests: Vec::new(),
            }
        });
        if contained.is_none() {
            t.0.ref_cardinality(name).map_err(|_| {
                rhai_err(format!("`{}` has no relation `{name}`", t.0.table_name()))
            })?;
        }
        Ok(RhaiRelation {
            table: t.0.clone(),
            q: RelationQuery::new(name),
            contained,
        })
    });

    engine.register_fn(
        "column",
        |t: &mut RhaiTable<T>, name: &str| -> Rhai<Ex<T>> {
            t.column_expr(name)?
                .map(RhaiExpr)
                .ok_or_else(|| rhai_err(format!("table.column(\"{name}\"): no such column")))
        },
    );

    // `table.sum(c)` and the like: one value over the rows the list matches,
    // the same on every row and every page.
    type Ops<S, V> = [(&'static str, fn(&S, Expression<V>) -> Expression<V>); 4];
    let ops: Ops<T::Select, T::Value> = [
        ("sum", |s, c| s.as_sum(c)),
        ("avg", |s, c| s.as_avg(c)),
        ("min", |s, c| s.as_min(c)),
        ("max", |s, c| s.as_max(c)),
    ];
    for (call, op) in ops {
        engine.register_fn(call, move |t: &mut RhaiTable<T>, c: &str| -> Rhai<Ex<T>> {
            let column = t.list_column(call, c)?;
            let duration = holds_duration(&t.0, c);
            let total =
                t.0.data_source()
                    .typed_aggregate(duration, column, |column| op(&t.list_select(), column));
            Ok(RhaiExpr(expr_any!("({})", (total))))
        });
    }
    engine.register_fn("count", |t: &mut RhaiTable<T>| -> Ex<T> {
        RhaiExpr(expr_any!("({})", (t.list_select().as_count())))
    });

    // `t.where(..)` starts a `RowCond`; each chained `.where(..)` adds a
    // condition, resolved against the same table, meaning `and`.
    engine.register_type_with_name::<RowCond<T>>("RowCondition");
    fn row_cond<T: TableSource>(table: RhaiTable<T>, first: Ex<T>) -> RowCond<T> {
        RowCond {
            table,
            operands: vec![first.0],
        }
    }
    engine.register_fn(
        "where",
        |t: &mut RhaiTable<T>, column: &str, value: Dynamic| -> Rhai<RowCond<T>> {
            Ok(row_cond(t.clone(), t.row_where(column, "eq", value)?))
        },
    );
    engine.register_fn(
        "where",
        |t: &mut RhaiTable<T>, column: &str, op: &str, value: Dynamic| -> Rhai<RowCond<T>> {
            Ok(row_cond(t.clone(), t.row_where(column, op, value)?))
        },
    );
    engine.register_fn(
        "where",
        |c: &mut RowCond<T>, column: &str, value: Dynamic| -> Rhai<RowCond<T>> {
            let mut c = c.clone();
            c.operands.push(c.table.row_where(column, "eq", value)?.0);
            Ok(c)
        },
    );
    engine.register_fn(
        "where",
        |c: &mut RowCond<T>, column: &str, op: &str, value: Dynamic| -> Rhai<RowCond<T>> {
            let mut c = c.clone();
            c.operands.push(c.table.row_where(column, op, value)?.0);
            Ok(c)
        },
    );
    // `.or_()` / `.and_()` (`register_operators!`) take a query expression;
    // these take a `RowCond` on either side.
    for (name, operator) in [("or_", "OR"), ("and_", "AND")] {
        let group = move |a: Dynamic, b: Dynamic| -> Rhai<Ex<T>> {
            let operand = |d: Dynamic| match condition_expr::<T>(d) {
                Ok(e) => Ok(e.0),
                Err(d) => super::operators::to_expr::<T::Value>(d),
            };
            Ok(RhaiExpr(
                ConditionGroup::new(operator, vec![operand(a)?, operand(b)?]).expr(),
            ))
        };
        engine.register_fn(name, move |a: RowCond<T>, b: Dynamic| {
            group(Dynamic::from(a), b)
        });
        engine.register_fn(name, move |a: Dynamic, b: RowCond<T>| {
            group(a, Dynamic::from(b))
        });
        engine.register_fn(name, move |a: RowCond<T>, b: RowCond<T>| {
            group(Dynamic::from(a), Dynamic::from(b))
        });
    }
    register_group!(engine, T, "or", "OR");
    register_group!(engine, T, "and", "AND");

    engine.register_fn("where", |r: &mut Rel<T>, column: &str, value: Dynamic| {
        r.clone().where_eq(column, value)
    });
    engine.register_fn(
        "where",
        |r: &mut Rel<T>, column: &str, op: &str, value: Dynamic| {
            r.clone().where_op(column, op, value)
        },
    );
    engine.register_fn("where", |r: &mut Rel<T>, condition: Ex<T>| {
        r.clone().where_expr(condition)
    });
    engine.register_fn("where", |r: &mut Rel<T>, condition: RowCond<T>| {
        r.clone().where_expr(condition.into_expr())
    });
    engine.register_fn("order_by", |r: &mut Rel<T>, column: &str| {
        r.clone().order_by(column, "asc")
    });
    engine.register_fn(
        "order_by",
        |r: &mut Rel<T>, column: &str, direction: &str| r.clone().order_by(column, direction),
    );
    engine.register_fn("limit", |r: &mut Rel<T>, limit: i64| r.clone().limit(limit));

    engine.register_fn("count", |r: &mut Rel<T>| r.aggregate(Aggregate::Count));
    engine.register_fn("exists", |r: &mut Rel<T>| r.aggregate(Aggregate::Exists));
    engine.register_fn("sum", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::Sum(c.into()))
    });
    engine.register_fn("min", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::Min(c.into()))
    });
    engine.register_fn("max", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::Max(c.into()))
    });
    engine.register_fn("avg", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::Avg(c.into()))
    });
    engine.register_fn("first", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::First(c.into()))
    });
    engine.register_fn("field", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::Field(c.into()))
    });
    engine.register_fn("join_json", |r: &mut Rel<T>, c: &str| {
        r.aggregate(Aggregate::JoinJson(c.into()))
    });
    engine.register_fn("join_concat", |r: &mut Rel<T>, c: &str, separator: &str| {
        r.aggregate(Aggregate::JoinConcat {
            column: c.into(),
            separator: separator.into(),
        })
    });
}

/// The relation vocabulary of every SQL dialect this build has, for a host
/// that runs data scripts over tables of any of them: the `table` a
/// `where_expr(|t| …)` closure gets is the dialect's own, so each needs its
/// methods.
pub fn register_relation_vocab(engine: &mut Engine) {
    #[cfg(feature = "sqlite")]
    register_relations::<crate::sqlite::SqliteDB>(engine);
    #[cfg(feature = "postgres")]
    register_relations::<crate::postgres::PostgresDB>(engine);
    #[cfg(feature = "mysql")]
    register_relations::<crate::mysql::MysqlDB>(engine);
}

/// Evaluate a column's `expr:` script on `host` into the expression the
/// column projects. With `table`, the script has it as `table`, so it can
/// build a relation expression; `env` carries the caller's other variables
/// (`session`, `app`). Each dialect's `eval_column_expr` calls this with its
/// own host.
pub fn eval_column_expr_on<T>(
    host: &vantage_rhai::Host,
    code: &str,
    table: Option<Table<T, EmptyEntity>>,
    env: vantage_rhai::Env,
) -> vantage_core::Result<Expression<T::Value>>
where
    T: TableSource + Send + Sync + 'static,
    T::Value: Clone + Send + Sync + 'static,
    T::Condition: Send + Sync,
{
    let env = match table {
        Some(table) => env.var("table", Dynamic::from(RhaiTable::new(table))),
        None => env,
    };
    host.compile(&vantage_rhai::Block::from(code))
        .and_then(|script| script.eval(&env))
        .and_then(|value| {
            condition_expr::<T>(value).map_err(|value| {
                vantage_rhai::RhaiError::wrong_type(
                    code,
                    std::any::type_name::<RhaiExpr<T::Value>>(),
                    &value,
                )
            })
        })
        .map(|expr| expr.0)
        .map_err(|e| vantage_core::error!(format!("expr: {e}"), detail = e.to_string()))
}
