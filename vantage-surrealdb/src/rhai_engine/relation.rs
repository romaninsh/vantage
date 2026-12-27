//! The relation vocabulary of an `expr:` script on SurrealDB: `table` and
//! `table.ref(name)`, narrowed and ordered, ending in an aggregate that
//! returns an expression (see `vantage-sql`'s for the SQL dialects).
//!
//! `table.sum(c)`, `avg`, `min`, `max` and `count()` aggregate the rows the
//! list matches, each as a `SET_TOTAL` block (a `ROW_TOTAL` one over a
//! child read through a relation).

use vantage_expressions::{Expression, Expressive, ExpressiveEnum, Selectable};
use vantage_rhai::rhai::{self, Dynamic, Engine};
use vantage_table::sorting::SortDirection;
use vantage_table::table::{Aggregate, RelationQuery, RollupOp, Table};
use vantage_types::EmptyEntity;

use crate::identifier::{Identifier, PARENT_DOT};
use crate::rhai_engine::operators::to_expr;
use crate::rhai_engine::types::RhaiExpr;
use crate::statements::select::render::SELECT_PREFIX;
use crate::surrealdb::SurrealDB;
use crate::surrealdb::declared::{coerce_column, is_duration};
use crate::surrealdb::rollup::{SET_TOTAL, aggregate, has_value};
use crate::{Expr, surreal_expr};

/// `table` in an `expr:` script: the table the column belongs to.
#[derive(Clone)]
pub struct RhaiTable(pub Table<SurrealDB, EmptyEntity>);

/// `table.ref(name)`: the rows `name` gives for the outer row.
#[derive(Clone)]
pub struct RhaiRelation {
    table: Table<SurrealDB, EmptyEntity>,
    q: RelationQuery<Expr>,
}

type Rhai<R> = Result<R, Box<rhai::EvalAltResult>>;

fn err(message: impl Into<String>) -> Box<rhai::EvalAltResult> {
    rhai::EvalAltResult::ErrorRuntime(message.into().into(), rhai::Position::NONE).into()
}

impl RhaiTable {
    /// Column `name` as an expression: an expression column's expression (a
    /// nested column's field read, an `expr:`), else the stored field. `None`
    /// when the table has no such column.
    fn column_expr(&self, name: &str) -> Rhai<Option<Expr>> {
        if let Some(expr) = self
            .0
            .try_expression_column(name)
            .map_err(|e| err(e.to_string()))?
        {
            return Ok(Some(expr));
        }
        Ok(self
            .0
            .columns()
            .get(name)
            .map(|column| Identifier::new(column.alias().unwrap_or(name)).expr()))
    }

    /// `op` over the rows the list matches: the table's conditions, a search
    /// and access rules included, without its order and page (a window is
    /// the table with a pagination set). Rows without the value are skipped.
    fn total(&self, call: &str, op: RollupOp, column: Option<&str>) -> Rhai<RhaiExpr> {
        let value = match column {
            None => Identifier::new(self.0.id_field_name()).expr(),
            Some(name) => {
                let expr = self.column_expr(name)?.ok_or_else(|| {
                    err(format!(
                        "table.{call}(\"{name}\"): `{}` has no column `{name}`",
                        self.0.table_name()
                    ))
                })?;
                surreal_expr!("({})", (expr))
            }
        };
        let mut select = self.0.select_empty();
        select.clear_order_by();
        select.set_limit(None, None);
        if column.is_some() {
            select.add_where_condition(has_value(value.clone()));
        }
        let mut correlated = false;
        select.where_conditions = std::mem::take(&mut select.where_conditions)
            .into_iter()
            .map(|condition| outer_parent(condition, &mut correlated))
            .collect();
        let rows = select.with_value().with_expression(value, None);
        let durations = column.filter(|name| is_duration(&self.0, name));
        let total = aggregate(op, surreal_expr!("({})", (rows.expr())), durations);
        let template = if correlated { ROW_TOTAL } else { SET_TOTAL };
        Ok(RhaiExpr(Expression::new(
            template,
            vec![ExpressiveEnum::Nested(total)],
        )))
    }
}

/// A total over a child read through a relation: its rows are the parent's,
/// named `$parent`. Inside the select that reads them `$parent` is that
/// select's own row, so the block names the parent first. It differs by
/// parent, so a list read leaves it where it stands.
const ROW_TOTAL: &str = "{ LET $set_parent = $parent; LET $set = {}; $set }";

/// `condition` with `$parent` read as `$set_parent`, except inside a
/// sub-select, where `$parent` is the sub-select's own outer row. Sets
/// `found` when one was. A relation's join is a
/// [`Parent::dot`](crate::identifier::Parent::dot); a
/// hand-written condition (`.where(surreal::expr("… $parent.x …"))`) names
/// the same parent in its text, so its `$parent` is renamed too.
fn outer_parent(condition: Expr, found: &mut bool) -> Expr {
    if condition.template.starts_with(SELECT_PREFIX) {
        return condition;
    }
    let template = if condition.template == PARENT_DOT {
        *found = true;
        SET_PARENT_DOT.to_string()
    } else if let Some(renamed) = renamed_parent(&condition.template) {
        *found = true;
        renamed
    } else {
        condition.template
    };
    let parameters = condition
        .parameters
        .into_iter()
        .map(|parameter| match parameter {
            ExpressiveEnum::Nested(nested) => ExpressiveEnum::Nested(outer_parent(nested, found)),
            other => other,
        })
        .collect();
    Expression::new(template, parameters)
}

/// [`PARENT_DOT`] read through the parent the block named first.
const SET_PARENT_DOT: &str = "$set_parent.{}";

/// `text` with each `$parent` parameter (not `$parent_x`) as `$set_parent`;
/// `None` when it has none. Text only: a sub-select written inside one
/// template, or `$parent` inside a quoted literal, is renamed too.
fn renamed_parent(text: &str) -> Option<String> {
    const PARENT: &str = "$parent";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut renamed = false;
    while let Some(at) = rest.find(PARENT) {
        let after = &rest[at + PARENT.len()..];
        let whole = !after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(&rest[..at]);
        out.push_str(if whole { "$set_parent" } else { PARENT });
        renamed |= whole;
        rest = after;
    }
    out.push_str(rest);
    renamed.then_some(out)
}

impl RhaiRelation {
    fn with_condition(&self, condition: Expr) -> Self {
        let mut next = self.clone();
        next.q.conditions.push(condition);
        next
    }

    fn order_by(&self, column: &str, direction: &str) -> Rhai<Self> {
        let direction = match direction.to_lowercase().as_str() {
            "asc" => SortDirection::Ascending,
            "desc" => SortDirection::Descending,
            other => {
                return Err(err(format!(
                    "order_by direction must be 'asc' or 'desc', got '{other}'"
                )));
            }
        };
        let mut next = self.clone();
        next.q.order.push((column.to_string(), direction));
        Ok(next)
    }

    fn aggregate(&self, aggregate: Aggregate) -> Rhai<RhaiExpr> {
        self.table
            .relation_expression(&self.q, &aggregate)
            .map(RhaiExpr)
            .map_err(|e| err(e.to_string()))
    }
}

/// Refuses `""`, also in a list, as the value of a `duration` column. Read as
/// `NONE` it would match the rows without a length.
fn refuse_blank(child: &Table<SurrealDB, EmptyEntity>, column: &str, value: &Dynamic) -> Rhai<()> {
    let is_blank = |v: &Dynamic| v.as_immutable_string_ref().is_ok_and(|s| s.is_empty());
    let in_list = || {
        let list = value.read_lock::<rhai::Array>();
        list.is_some_and(|list| list.iter().any(is_blank))
    };
    if is_duration(child, column) && (is_blank(value) || in_list()) {
        return Err(err(format!("where({column}): the value is empty")));
    }
    Ok(())
}

/// `value` as `column` of `child` compares it: a plain value on a `duration`
/// column is typed as a write types it, so `"120m"` is 2 hours and `90` is
/// refused. Anything else is as given.
fn duration_operand(
    child: &Table<SurrealDB, EmptyEntity>,
    column: &str,
    value: Expr,
) -> Rhai<Expr> {
    match &value.parameters[..] {
        [ExpressiveEnum::Scalar(given)] if value.template == "{}" && is_duration(child, column) => {
            coerce_column(child, column, given.clone())
                .map(|typed| surreal_expr!("{}", typed))
                .map_err(|e| err(e.to_string()))
        }
        _ => Ok(value),
    }
}

/// Register `ref()`, `column()` and the list aggregates on [`RhaiTable`], and
/// the narrowing methods and aggregates on [`RhaiRelation`].
pub fn register_relations(engine: &mut Engine) {
    engine.register_type_with_name::<RhaiTable>("Table");
    engine.register_type_with_name::<RhaiRelation>("Relation");

    engine.register_fn(
        "ref",
        |t: &mut RhaiTable, name: &str| -> Rhai<RhaiRelation> {
            t.0.ref_cardinality(name)
                .map_err(|_| err(format!("`{}` has no relation `{name}`", t.0.table_name())))?;
            Ok(RhaiRelation {
                table: t.0.clone(),
                q: RelationQuery::new(name),
            })
        },
    );
    engine.register_fn(
        "column",
        |t: &mut RhaiTable, name: &str| -> Rhai<RhaiExpr> {
            t.column_expr(name)?
                .map(RhaiExpr)
                .ok_or_else(|| err(format!("table.column(\"{name}\"): no such column")))
        },
    );
    for (call, op) in [
        ("sum", RollupOp::Sum),
        ("avg", RollupOp::Avg),
        ("min", RollupOp::Min),
        ("max", RollupOp::Max),
    ] {
        engine.register_fn(call, move |t: &mut RhaiTable, c: &str| {
            t.total(call, op, Some(c))
        });
    }
    engine.register_fn("count", |t: &mut RhaiTable| {
        t.total("count", RollupOp::Count, None)
    });
    engine.register_fn(
        "where",
        |r: &mut RhaiRelation, column: &str, value: Dynamic| -> Rhai<RhaiRelation> {
            let given = to_expr(value.clone())?;
            // The column is the child's: an unknown one is an error, and an
            // expression column compares its expression. The child is this
            // row's, so a total in that expression is over its rows.
            let child = r
                .table
                .get_ref_target_erased(&r.q.relation)
                .and_then(|child| r.table.correlate_ref_target(&r.q.relation, child, None))
                .map_err(|e| err(e.to_string()))?;
            let target = child
                .try_get_column_expr(column)
                .map_err(|e| err(e.to_string()))?
                .ok_or_else(|| {
                    err(format!(
                        "relation `{}` has no column `{column}` (table `{}`)",
                        r.q.relation,
                        child.table_name()
                    ))
                })?;
            refuse_blank(&child, column, &value)?;
            let value = duration_operand(&child, column, given)?;
            let target = match child.is_calculated_column(column) {
                true => surreal_expr!("({})", (target)),
                false => Identifier::new(column).expr(),
            };
            Ok(r.with_condition(surreal_expr!("{} = {}", (target), (value))))
        },
    );
    engine.register_fn("where", |r: &mut RhaiRelation, condition: RhaiExpr| {
        r.with_condition(condition.0.expr())
    });
    engine.register_fn("order_by", |r: &mut RhaiRelation, column: &str| {
        r.order_by(column, "asc")
    });
    engine.register_fn(
        "order_by",
        |r: &mut RhaiRelation, column: &str, direction: &str| r.order_by(column, direction),
    );
    engine.register_fn(
        "limit",
        |r: &mut RhaiRelation, limit: i64| -> Rhai<RhaiRelation> {
            if limit < 0 {
                return Err(err(format!("limit must be 0 or more, got {limit}")));
            }
            let mut next = r.clone();
            next.q.limit = Some(limit);
            Ok(next)
        },
    );

    engine.register_fn("count", |r: &mut RhaiRelation| {
        r.aggregate(Aggregate::Count)
    });
    engine.register_fn("exists", |r: &mut RhaiRelation| {
        r.aggregate(Aggregate::Exists)
    });
    engine.register_fn("sum", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::Sum(c.into()))
    });
    engine.register_fn("min", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::Min(c.into()))
    });
    engine.register_fn("max", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::Max(c.into()))
    });
    engine.register_fn("avg", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::Avg(c.into()))
    });
    engine.register_fn("first", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::First(c.into()))
    });
    engine.register_fn("field", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::Field(c.into()))
    });
    engine.register_fn("join_json", |r: &mut RhaiRelation, c: &str| {
        r.aggregate(Aggregate::JoinJson(c.into()))
    });
    engine.register_fn(
        "join_concat",
        |r: &mut RhaiRelation, c: &str, separator: &str| {
            r.aggregate(Aggregate::JoinConcat {
                column: c.into(),
                separator: separator.into(),
            })
        },
    );
}
