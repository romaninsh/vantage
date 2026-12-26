//! A table's `duration` columns, and the conditions on them as they are sent.

use serde_json::Value;
use vantage_core::{Result, VantageError, error};
use vantage_expressions::DeferredFn;
use vantage_expressions::traits::expressive::ExpressiveEnum;
use vantage_table::table::Table;
use vantage_types::Entity;

use crate::durations;
use crate::graphql::api::GraphqlApi;
use crate::graphql::condition::{FieldCondition, GraphqlCondition, GraphqlOp};
use crate::graphql::types::AnyGraphqlType;

/// The columns `table` declares as durations.
pub(crate) fn duration_columns<E: Entity<AnyGraphqlType>>(
    table: &Table<GraphqlApi, E>,
) -> Vec<String> {
    table.duration_columns().map(String::from).collect()
}

/// `condition` with every operand of a column in `columns` as ISO 8601. A
/// deferred operand is converted once it is known.
///
/// None is null, which some servers (Hasura v1) read as no filter at all.
/// Equality with null becomes a null check; a null elsewhere, one a deferred
/// operand resolves to and empty text are refused.
pub(crate) fn with_iso_operands(
    condition: &GraphqlCondition,
    columns: &[String],
) -> Result<GraphqlCondition> {
    let all = |parts: &[GraphqlCondition]| {
        parts
            .iter()
            .map(|part| with_iso_operands(part, columns))
            .collect::<Result<Vec<_>>>()
    };
    // A pattern is no length, and a null check ignores its operand.
    let takes_length = |field: &String, op: &GraphqlOp| {
        use GraphqlOp::{ILike, IsNotNull, IsNull, Like};
        columns.contains(field) && !matches!(op, Like | ILike | IsNull | IsNotNull)
    };
    Ok(match condition {
        GraphqlCondition::Field(fc) if takes_length(&fc.field, &fc.op) => {
            let (op, value) = match (&fc.op, &fc.value) {
                (GraphqlOp::Eq, Value::Null) => (GraphqlOp::IsNull, Value::Null),
                (GraphqlOp::Ne, Value::Null) => (GraphqlOp::IsNotNull, Value::Null),
                (op, value) => (op.clone(), iso_operand(&fc.field, value)?),
            };
            FieldCondition::new(fc.field.clone(), op, value).into()
        }
        GraphqlCondition::DeferredField {
            field,
            op,
            value_fn,
        } if takes_length(field, op) => {
            let (column, value_fn) = (field.clone(), value_fn.clone());
            let converted = DeferredFn::new(move || {
                let (column, value_fn) = (column.clone(), value_fn.clone());
                Box::pin(async move {
                    Ok(match value_fn.call().await? {
                        ExpressiveEnum::Scalar(value) => ExpressiveEnum::Scalar(
                            AnyGraphqlType::untyped(iso_operand(&column, value.value())?),
                        ),
                        other => other,
                    })
                })
            });
            GraphqlCondition::deferred_field(field, op.clone(), converted)
        }
        GraphqlCondition::And(parts) => GraphqlCondition::And(all(parts)?),
        GraphqlCondition::Or(parts) => GraphqlCondition::Or(all(parts)?),
        GraphqlCondition::Not(inner) => {
            GraphqlCondition::Not(Box::new(with_iso_operands(inner, columns)?))
        }
        other => other.clone(),
    })
}

/// One operand, or each of the list an `IN` takes. One without a length is
/// refused.
fn iso_operand(column: &str, value: &Value) -> Result<Value> {
    let iso = |value: &Value| match durations::iso(column, value)? {
        Value::Null => Err(error!(format!(
            "`{column}`: a GraphQL filter needs a length, not null or empty text"
        ))),
        length => Ok(length),
    };
    match value {
        Value::Array(items) => items.iter().map(iso).collect(),
        single => iso(single),
    }
    .map_err(VantageError::mark_invalid_value)
}
