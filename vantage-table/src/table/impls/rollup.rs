//! Roll-up columns: an aggregate over the rows a has_many relation gives for
//! each parent row (an invoice's total over its lines).

use std::sync::Arc;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_expressions::{Expression, Expressive, Selectable, SelectableDataSource, expr_any};
use vantage_types::temporal::{as_duration, duration, duration_cell};
use vantage_types::{EmptyEntity, Entity};
use vantage_vista::{ColumnFamily, ReferenceKind};

use crate::{
    source::SelectSeed,
    table::{Table, base::ExpressionFn},
    traits::{column_like::ColumnLike, table_source::TableSource},
};

/// The aggregate a roll-up column computes. Over no rows, `Count` and `Sum`
/// give 0; `Min`, `Max` and `Avg` give null.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RollupOp {
    Count,
    Sum,
    Min,
    Max,
    Avg,
}

/// Nanoseconds in a second.
const SECOND: i128 = 1_000_000_000;

impl RollupOp {
    /// The total of `cells` of the duration column `column`, as a duration
    /// cell. Null and empty ones are skipped, so none at all sum to a zero
    /// duration and have a null mean, minimum and maximum; `Count` is how many
    /// are left. A mean is cut to the nanosecond.
    ///
    /// Any other cell that isn't a duration fails the total, which would
    /// otherwise be short without saying so, and so does a total too long for
    /// a duration.
    pub fn total_durations<'a>(
        self,
        column: &str,
        cells: impl IntoIterator<Item = &'a CborValue>,
    ) -> Result<CborValue> {
        let (mut count, mut sum) = (0i128, 0i128);
        let (mut shortest, mut longest) = (None::<i128>, None::<i128>);
        for cell in cells {
            // Most cells are read as they are; `duration_cell` would build each one anew.
            let length = match as_duration(cell) {
                None => as_duration(&duration_cell(column, cell)?),
                read => read,
            };
            let Some(length) = length else {
                continue;
            };
            let nanos =
                i128::from(length.num_seconds()) * SECOND + i128::from(length.subsec_nanos());
            count += 1;
            sum += nanos;
            shortest = Some(shortest.map_or(nanos, |s| s.min(nanos)));
            longest = Some(longest.map_or(nanos, |l| l.max(nanos)));
        }
        let total = match self {
            RollupOp::Count => return Ok(CborValue::Integer((count as u64).into())),
            RollupOp::Sum => Some(sum),
            RollupOp::Min => shortest,
            RollupOp::Max => longest,
            RollupOp::Avg => sum.checked_div(count),
        };
        let Some(nanos) = total else {
            return Ok(CborValue::Null);
        };
        i64::try_from(nanos.div_euclid(SECOND))
            .ok()
            .and_then(|seconds| TimeDelta::new(seconds, nanos.rem_euclid(SECOND) as u32))
            .map(|total| duration(&total))
            .ok_or_else(|| {
                let seconds = nanos / SECOND;
                error!(format!(
                    "`{column}`: the total of {seconds} seconds is too long for a duration"
                ))
            })
    }
}

impl<T: TableSource + 'static, E: Entity<T::Value> + 'static> Table<T, E> {
    /// The table roll-up column `name` aggregates: `relation`'s target,
    /// built now. `column` is the target column it reads. Every backend's
    /// [`TableSource::rollup_expression`] starts here, so the refusals are
    /// the same on each.
    pub fn rollup_target(
        &self,
        name: &str,
        relation: &str,
        column: Option<&str>,
    ) -> Result<Table<T, EmptyEntity>> {
        let target = self.get_ref_target_erased(relation)?;
        // Over its own table the column would read itself, without end.
        if target.table_name() == self.table_name() && column == Some(name) {
            return Err(error!(
                "a roll-up column can't aggregate itself",
                column = name,
                relation = relation,
                table = self.table_name()
            ));
        }
        // A window would aggregate one page of children, or, past the first
        // page, skip the aggregate's only row.
        if target.pagination().is_some() {
            return Err(error!(
                "a roll-up's relation target can't have pagination",
                relation = relation,
                table = self.table_name()
            ));
        }
        Ok(target)
    }
}

impl<T, E> Table<T, E>
where
    T: SelectableDataSource<T::Value, T::Condition> + TableSource,
    T::Source: SelectSeed<T::Select, T::Value, T::Condition>,
    T::Select: Expressive<T::Value>,
    T::Value: From<String>,
    T::Column<T::AnyType>: Expressive<T::Value>,
    E: Entity<T::Value> + 'static,
{
    /// Add a read-only column `name` holding `op` over `column` of the rows
    /// `relation` gives for each row, narrowed by `condition`. `column` is
    /// required for every op but `Count`.
    ///
    /// The column is an expression column like any other
    /// ([`Self::with_try_expression`]): the backend renders it
    /// ([`TableSource::rollup_expression`], a correlated subquery by default)
    /// each time a query that includes the column is built. The relation's
    /// target is built then, not here, so adding a roll-up builds no table.
    ///
    /// Errors here: an unknown relation, one that isn't a has_many, an op
    /// without the column it needs.
    ///
    /// Errors when a query includes the column ([`Self::try_select`]), and
    /// from [`Self::check_expressions`]: a target that fails to build or has
    /// a window, an unknown or computed child column, a column that would
    /// aggregate itself, a backend that refuses roll-ups.
    pub fn with_rollup(
        mut self,
        name: &str,
        relation: &str,
        op: RollupOp,
        column: Option<&str>,
        condition: Option<T::Condition>,
    ) -> Result<Self> {
        if self.ref_cardinality(relation)? != ReferenceKind::HasMany {
            return Err(error!(
                "a roll-up needs a has_many relation",
                relation = relation,
                table = self.table_name()
            ));
        }
        if op != RollupOp::Count && column.is_none() {
            return Err(error!("roll-up needs a column", op = op));
        }
        let rollup = name.to_string();
        let relation = relation.to_string();
        let column = column.map(str::to_string);
        let expr_fn: ExpressionFn<T> = Arc::new(move |parent| {
            parent.data_source().rollup_expression(
                parent,
                &rollup,
                &relation,
                op,
                column.as_deref(),
                condition.clone(),
            )
        });
        self.expressions.insert(name.to_string(), expr_fn);
        Ok(self)
    }

    /// `op` over `column` of this table's rows as a parenthesised subquery,
    /// with the sum wrapped in `COALESCE(…, 0)` so no rows read 0 (a zero
    /// length for a duration column). An expression column is aggregated by
    /// its expression.
    pub fn aggregate_query(
        &self,
        op: RollupOp,
        column: Option<&str>,
    ) -> Result<Expression<T::Value>> {
        if op == RollupOp::Count {
            return Ok(self.get_count_query());
        }
        let name = column.ok_or_else(|| error!("roll-up needs a column", op = op))?;
        let value = self.try_get_column_expr(name)?.ok_or_else(|| {
            error!(
                "roll-up column not found",
                column = name,
                table = self.table_name()
            )
        })?;
        let mut rows = self.select_empty();
        rows.clear_order_by();
        let aggregate = |value| match op {
            RollupOp::Sum => expr_any!(
                &format!("COALESCE(({{}}), {})", self.sum_of_none(column)),
                (rows.as_sum(value))
            ),
            RollupOp::Min => expr_any!("({})", (rows.as_min(value))),
            RollupOp::Max => expr_any!("({})", (rows.as_max(value))),
            RollupOp::Avg => expr_any!("({})", (rows.as_avg(value))),
            RollupOp::Count => unreachable!("counted above"),
        };
        Ok(self
            .data_source()
            .typed_aggregate(self.holds_duration(name), value, aggregate))
    }

    /// The SQL literal for a sum of `column` over no rows. A database with a
    /// duration type won't mix one with the number 0, so a duration column's
    /// zero is an untyped literal that takes the sum's type.
    pub(super) fn sum_of_none(&self, column: Option<&str>) -> &'static str {
        if column.is_some_and(|name| self.holds_duration(name)) {
            "'0'"
        } else {
            "0"
        }
    }
}

impl<T: TableSource, E: Entity<T::Value>> Table<T, E> {
    /// The names of the columns declared a duration, by
    /// [`Column::family`](vantage_vista::Column::family). One of a list of
    /// durations isn't.
    pub fn duration_columns(&self) -> impl Iterator<Item = &str> {
        let columns = self.columns().iter();
        columns
            .filter(|(name, column)| is_duration(name, column.get_type()))
            .map(|(name, _)| name.as_str())
    }

    /// Whether this table declares `column` a duration.
    pub(crate) fn holds_duration(&self, column: &str) -> bool {
        self.duration_columns().any(|name| name == column)
    }
}

/// Whether column `name`, declared as the Rust type `declared`, holds a
/// duration.
pub(super) fn is_duration(name: &str, declared: &'static str) -> bool {
    vantage_vista::Column::new(name, declared).family() == Some(ColumnFamily::Duration)
}
