//! Roll-up columns on SurrealDB.
//!
//! Over the child's only `REFERENCE` link the child rows come from a
//! record-reference lookup, `<~line[WHERE …]`, read off the parent record.
//! Over any other link (a plain one, or one of several `REFERENCE` fields,
//! which a bare lookup would mix), or before [`SurrealDB::check_schema`] ran,
//! they come from a correlated subquery,
//! `(SELECT VALUE … FROM line WHERE invoice = $parent.id)`. Both feed the same
//! aggregate, so they give the same numbers. A `keys:` join on another parent
//! column reads it instead: `doc<~line`, `WHERE doc = $parent.doc`.

use chrono::TimeDelta;
use vantage_core::{Result, error};
use vantage_expressions::{Expression, Expressive, ExpressiveEnum};
use vantage_table::source::SelectSource;
use vantage_table::table::{Aggregate, RelationQuery, RollupOp, Table};
use vantage_types::{EmptyEntity, Entity};
use vantage_vista::ReferenceKind;

use crate::identifier::Identifier;
use crate::sum::Fx;
use crate::surreal_return::SurrealReturn;
use crate::surrealdb::SurrealDB;
use crate::surrealdb::declared::is_duration;
use crate::{AnySurrealType, Expr, surreal_expr};

impl SurrealDB {
    pub(crate) fn render_rollup<E: Entity<AnySurrealType> + 'static>(
        &self,
        parent: &Table<SurrealDB, E>,
        name: Option<&str>,
        relation: &str,
        op: RollupOp,
        column: Option<&str>,
        condition: Option<Expr>,
    ) -> Result<Expr> {
        // The lookup follows one link; the other keys would be dropped.
        let keys = parent.ref_keys(relation)?;
        if keys.len() > 1 {
            return Err(error!(
                format!(
                    "roll-up over `{relation}`: SurrealDB can't join a roll-up by more than \
                     one key"
                ),
                relation = relation,
                table = parent.table_name()
            ));
        }
        let child = match name {
            Some(name) => parent.rollup_target(name, relation, column)?,
            None => parent.get_ref_target_erased(relation)?,
        };
        let value = match op {
            RollupOp::Count => None,
            _ => {
                let name = column.ok_or_else(|| error!("roll-up needs a column", op = op))?;
                // `<~…`.field reads the stored field; an expression column
                // is read by the sub-select, which renders it.
                if child.is_calculated_column(name) {
                    let mut q = RelationQuery::new(relation);
                    q.conditions.extend(condition);
                    let aggregate = Aggregate::from_rollup(op, column)?;
                    return self.relation_rows(parent, child, &q, &aggregate);
                }
                if !child.columns().contains_key(name) {
                    return Err(error!(
                        "roll-up column not found",
                        column = name,
                        table = child.table_name()
                    ));
                }
                Some(name)
            }
        };

        let durations = value.filter(|name| is_duration(&child, name));

        // Rows without the value are skipped, as SQL's aggregates skip NULL;
        // `math::sum` would refuse a NONE.
        let mut filters: Vec<Expr> = condition.into_iter().collect();
        if let Some(name) = value {
            filters.push(has_value(Identifier::new(name).expr()));
        }

        let link = parent.ref_foreign_key(relation)?;
        // The parent column the link holds: its id, or a `keys:` join's own
        // column, whose value the child's link field references.
        let from = keys
            .into_iter()
            .next()
            .map(|key| key.from)
            .filter(|from| *from != parent.id_field_name());
        let has_many = parent.ref_cardinality(relation)? == ReferenceKind::HasMany;
        let checked = self.is_reference_link(child.table_name(), &link);
        // `<~` reads the stored table; a query-sourced child keeps its query
        // through the subquery.
        let stored = matches!(child.source(), SelectSource::Name(_));

        // A bare `<~child` follows every `REFERENCE` field of the child, so it
        // is taken only when `link` is the only one.
        let sole = self.is_sole_reference_link(child.table_name(), &link);
        let rows = if has_many && stored && sole {
            referenced_rows(&child, from.as_deref(), filters, value)
        } else {
            if has_many && stored && checked != Some(true) {
                // The table the link points at: the parent, or the one a
                // has_one on the key column names (else any record).
                let linked = match from.as_deref() {
                    None => Some(parent.table_name().to_string()),
                    Some(from) => parent.has_one_target(from),
                };
                self.warn_slow_rollup(
                    child.table_name(),
                    &link,
                    linked.as_deref(),
                    checked.is_some(),
                );
            }
            // `$parent` names the outer row, so a child over the parent's
            // own table needs no alias.
            let mut child = parent.correlate_ref_target(relation, child, None)?;
            for filter in filters {
                child.add_condition(filter);
            }
            let select = child
                .select_empty()
                .with_value()
                .field(Identifier::new(value.unwrap_or("id")));
            surreal_expr!("({})", (select.expr()))
        };
        Ok(aggregate(op, rows, durations))
    }
}

/// `<~child[WHERE …].value`, over the child's only `REFERENCE` link: the
/// child's own conditions and `filters` apply to the referencing records.
/// With `from`, the records referencing the parent's `from` column instead,
/// `(from<~child… ?? [])`: a parent without one has no rows.
fn referenced_rows(
    child: &Table<SurrealDB, EmptyEntity>,
    from: Option<&str>,
    filters: Vec<Expr>,
    value: Option<&str>,
) -> Expr {
    let conditions: Vec<Expr> = child.conditions().cloned().chain(filters).collect();
    let mut rows = surreal_expr!("<~{}", (Identifier::new(child.table_name())));
    if let Some(from) = from {
        rows = surreal_expr!("{}{}", (Identifier::new(from)), (rows));
    }
    if !conditions.is_empty() {
        rows = surreal_expr!(
            "{}[WHERE {}]",
            (rows),
            (crate::statements::select::render::and_all(conditions))
        );
    }
    if let Some(name) = value {
        rows = surreal_expr!("{}.{}", (rows), (Identifier::new(name)));
    }
    if from.is_some() {
        rows = surreal_expr!("({} ?? [])", (rows));
    }
    rows
}

/// `value` is neither NONE nor NULL: a row without it is skipped, as SQL's
/// aggregates skip NULL.
pub(crate) fn has_value(value: Expr) -> Expr {
    surreal_expr!("{} != NONE AND {} != NULL", (value.clone()), (value))
}

/// The template of a total over a table's rows (`table.sum(c)`): a block
/// valid on its own, which a list read can find and calculate once. The
/// block ends in `$set`, not `RETURN $set`: inside a larger expression a
/// `RETURN` makes the total the whole expression's value
/// (`litres / { …; RETURN $set }` reads as the total).
pub(crate) const SET_TOTAL: &str = "{ LET $set = {}; $set }";

/// The sum of `$lengths`, as `math::sum` refuses durations: whole seconds and
/// the nanoseconds left over, apart. A decimal past 7.9e28 doesn't fail the
/// query, it panics and stops the server, and six long durations in
/// nanoseconds get there; the seconds take over four billion of the longest.
/// Decimals, because `math::sum` over ints wraps without an error.
const ADD_UP: &str = "LET $secs = math::sum(array::map($lengths, \
                      |$v| <decimal> duration::secs($v))); \
                      LET $nanos = math::sum(array::map($lengths, \
                      |$v| <decimal> duration::nanos($v) % 1000000000))";

/// The sum over `$count` lengths as their mean, to a whole nanosecond. The
/// remainder is taken out first, so the seconds divide without rounding.
const DIVIDE: &str = "LET $over = $secs % $count; \
                      LET $secs = ($secs - $over) / $count; \
                      LET $nanos = math::round(($over * 1000000000 + $nanos) / $count)";

/// `$secs` and `$nanos` as a duration. A total with more seconds than
/// `TimeDelta::MAX` has is an error naming `column`.
fn to_duration(column: &str) -> Expr {
    let most = TimeDelta::MAX.num_seconds();
    let too_long = format!("the total of `{column}` is too long for a duration");
    surreal_expr!(
        "LET $whole = $secs + math::floor($nanos / 1000000000); \
         IF $whole > {} { THROW {} }; \
         duration::from_secs(<int> $whole) + duration::from_nanos(<int> ($nanos % 1000000000))",
        most,
        too_long
    )
}

/// `op` over the duration column `column` of `table`'s rows, those without a
/// value skipped. `None` for a column that isn't declared a `duration`.
pub(crate) fn duration_total<E: Entity<AnySurrealType>>(
    table: &Table<SurrealDB, E>,
    op: RollupOp,
    column: &str,
) -> Result<Option<Expr>> {
    if !is_duration(table, column) {
        return Ok(None);
    }
    let Some(value) = table.try_get_column_expr(column)? else {
        return Ok(None);
    };
    let mut select = table.select_empty();
    select.order_by.clear();
    let rows = surreal_expr!(
        "array::filter(({}), |$v| $v != NONE AND $v != NULL)",
        (select.only(value).expr())
    );
    Ok(Some(
        SurrealReturn::new(aggregate(op, rows, Some(column))).expr(),
    ))
}

/// `op` over the array `rows`. Over no rows `count` and `math::sum` give 0 and
/// `array::min` / `array::max` NONE; `math::mean` gives NaN, so the mean is
/// taken only over a non-empty array. `durations` names the column when the
/// rows are durations. Those are cast first: a length stored as text sorts
/// before every duration, so `array::min` would pick it. Empty text is no
/// value, as a vista reads it.
pub(crate) fn aggregate(op: RollupOp, rows: Expr, durations: Option<&str>) -> Expr {
    let rows = match (op, durations) {
        (RollupOp::Count, _) | (_, None) => rows,
        _ => surreal_expr!(
            "array::map(array::filter({}, |$v| $v != ''), |$v| <duration> $v)",
            (rows)
        ),
    };
    let call = |name: &str| Fx::new(name, vec![rows.clone()]).expr();
    match (op, durations) {
        (RollupOp::Sum, Some(column)) => surreal_expr!(
            "{ LET $lengths = {}; {}; {} }",
            (rows),
            (surreal_expr!(ADD_UP)),
            (to_duration(column))
        ),
        (RollupOp::Avg, Some(column)) => surreal_expr!(
            "{ LET $lengths = {}; LET $count = array::len($lengths); \
             IF $count > 0 { {}; {}; {} } ELSE { NONE } }",
            (rows),
            (surreal_expr!(ADD_UP)),
            (surreal_expr!(DIVIDE)),
            (to_duration(column))
        ),
        (RollupOp::Count, _) => call("count"),
        (RollupOp::Sum, None) => call("math::sum"),
        (RollupOp::Min, _) => call("array::min"),
        (RollupOp::Max, _) => call("array::max"),
        (RollupOp::Avg, None) => Expression::new(
            "{ LET $rollup = {}; IF array::len($rollup) > 0 { math::mean($rollup) } ELSE { NONE } }",
            vec![ExpressiveEnum::Nested(rows)],
        ),
    }
}
