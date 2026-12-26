//! Conditions evaluated in memory, for a root field that takes no filter
//! argument.
//!
//! Vista treats equality push-down as universal, so a consumer narrowing
//! such a table never learns the server can't do it. Dropping the condition
//! at render time and returning every row would silently widen the result
//! — a relation tab would list every parent's children — so the driver
//! honours it here instead.

use serde_json::Value;
use vantage_core::{VantageError, error};
use vantage_dataset::traits::Result;
use vantage_expressions::traits::expressive::ExpressiveEnum;
use vantage_types::json_to_cbor;
use vantage_types::temporal::{as_duration, duration_cell};

use crate::graphql::condition::{FieldCondition, GraphqlCondition, GraphqlOp};
use crate::graphql::impls::lengths::with_iso_operands;
use crate::graphql::impls::search::unescape_like;
use crate::graphql::types::GraphqlType as _;

/// Resolve a dotted path against a row. A missing or null link yields
/// `None`, so `run.commit.hash` on a run with no commit is absent rather
/// than an error.
pub(crate) fn pluck<'a>(row: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cursor = row;
    for segment in path.split('.') {
        cursor = cursor.get(segment)?;
    }
    Some(cursor)
}

/// Keep the rows every condition matches. The columns in `durations` are
/// compared by length.
pub(crate) async fn retain_matching(
    rows: Vec<Value>,
    conditions: &[GraphqlCondition],
    durations: &[String],
) -> Result<Vec<Value>> {
    // What would not be sent is refused here too.
    let conditions = conditions
        .iter()
        .map(|condition| with_iso_operands(condition, durations))
        .collect::<Result<Vec<_>>>()?;
    // Resolved up front: a deferred value fetches the parent table, so
    // resolving per row would issue one round trip per row and could
    // compare different rows against different values.
    let conditions = resolve_deferred(&conditions).await?;
    let mut kept = Vec::with_capacity(rows.len());
    let all = GraphqlCondition::And(conditions);
    for row in rows {
        if matches_condition(&row, &all, durations)? {
            kept.push(row);
        }
    }
    Ok(kept)
}

/// Replace every `DeferredField` with the plain `Field` it resolves to,
/// walking nested groups. `Deferred` produces a dialect-shaped filter
/// object rather than `field op value`, so there is nothing to evaluate
/// against a row — refusing beats quietly keeping every row.
fn resolve_deferred<'a>(
    conditions: &'a [GraphqlCondition],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<GraphqlCondition>>> + Send + 'a>>
{
    Box::pin(async move {
        let mut out = Vec::with_capacity(conditions.len());
        for condition in conditions {
            out.push(match condition {
                GraphqlCondition::DeferredField {
                    field,
                    op,
                    value_fn,
                } => {
                    let value = match value_fn.call().await? {
                        ExpressiveEnum::Scalar(v) => v.to_json(),
                        other => {
                            return Err(error!(
                                "Deferred filter resolved to a non-scalar",
                                got = format!("{:?}", other)
                            ));
                        }
                    };
                    GraphqlCondition::Field(FieldCondition::new(field.clone(), op.clone(), value))
                }
                GraphqlCondition::And(parts) => {
                    GraphqlCondition::And(resolve_deferred(parts).await?)
                }
                GraphqlCondition::Or(parts) => GraphqlCondition::Or(resolve_deferred(parts).await?),
                GraphqlCondition::Not(inner) => GraphqlCondition::Not(Box::new(
                    resolve_deferred(std::slice::from_ref(inner.as_ref()))
                        .await?
                        .remove(0),
                )),
                GraphqlCondition::Deferred(_) => {
                    return Err(error!(
                        "Deferred filter cannot be applied client-side; \
                         this root field accepts no filter argument"
                    ));
                }
                plain => plain.clone(),
            });
        }
        Ok(out)
    })
}

/// Evaluate a deferred-free condition against one row.
fn matches_condition(
    row: &Value,
    condition: &GraphqlCondition,
    durations: &[String],
) -> Result<bool> {
    match condition {
        GraphqlCondition::Field(fc) => match fc.op {
            GraphqlOp::Like | GraphqlOp::ILike => Ok(compare(row, &fc.field, &fc.op, &fc.value)),
            _ if durations.contains(&fc.field) => compare_lengths(row, fc),
            _ => Ok(compare(row, &fc.field, &fc.op, &fc.value)),
        },
        GraphqlCondition::And(parts) => {
            for part in parts {
                if !matches_condition(row, part, durations)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        GraphqlCondition::Or(parts) => {
            for part in parts {
                if matches_condition(row, part, durations)? {
                    return Ok(true);
                }
            }
            Ok(parts.is_empty())
        }
        GraphqlCondition::Not(inner) => Ok(!matches_condition(row, inner, durations)?),
        // `resolve_deferred` removed these before the row loop.
        GraphqlCondition::DeferredField { .. } | GraphqlCondition::Deferred(_) => Ok(false),
    }
}

/// [`compare`] on a duration column: `120m` equals `PT2H`, and `10h` is more
/// than `9h`. A cell that isn't a length is an error; [`with_iso_operands`]
/// has refused such an operand, and a null one.
fn compare_lengths(row: &Value, condition: &FieldCondition) -> Result<bool> {
    let field = condition.field.as_str();
    let length = |value: &Value| {
        duration_cell(field, &json_to_cbor(value.clone())).map(|cell| as_duration(&cell))
    };
    let held = length(pluck(row, field).unwrap_or(&Value::Null))?;
    match condition.op {
        GraphqlOp::IsNull => return Ok(held.is_none()),
        GraphqlOp::IsNotNull => return Ok(held.is_some()),
        _ => {}
    }
    let wanted = match &condition.value {
        Value::Array(items) => items.iter().map(length).collect::<Result<Vec<_>>>(),
        single => length(single).map(|wanted| vec![wanted]),
    }
    .map_err(VantageError::mark_invalid_value)?;
    let ordering = match (held, wanted.first()) {
        (Some(held), Some(Some(wanted))) => Some(held.cmp(wanted)),
        _ => None,
    };
    Ok(match condition.op {
        GraphqlOp::Eq | GraphqlOp::In => wanted.contains(&held),
        GraphqlOp::Ne | GraphqlOp::NotIn => !wanted.contains(&held),
        GraphqlOp::Gt => ordering.is_some_and(|o| o.is_gt()),
        GraphqlOp::Gte => ordering.is_some_and(|o| o.is_ge()),
        GraphqlOp::Lt => ordering.is_some_and(|o| o.is_lt()),
        GraphqlOp::Lte => ordering.is_some_and(|o| o.is_le()),
        GraphqlOp::IsNull | GraphqlOp::IsNotNull | GraphqlOp::Like | GraphqlOp::ILike => false,
    })
}

/// Compare one row's value at `path` against `expected`. Ordering
/// comparisons work on numbers and strings; everything else falls back to
/// structural equality.
fn compare(row: &Value, path: &str, op: &GraphqlOp, expected: &Value) -> bool {
    let actual = pluck(row, path).unwrap_or(&Value::Null);
    let ordering = || match (actual.as_f64(), expected.as_f64()) {
        (Some(a), Some(b)) => a.partial_cmp(&b),
        _ => match (actual.as_str(), expected.as_str()) {
            (Some(a), Some(b)) => Some(a.cmp(b)),
            _ => None,
        },
    };
    let contains = || match expected {
        Value::Array(items) => items.iter().any(|item| item == actual),
        single => single == actual,
    };
    let text_match = |case_sensitive: bool| match (actual.as_str(), expected.as_str()) {
        (Some(a), Some(pattern)) => {
            if case_sensitive {
                like_matches(a, pattern)
            } else {
                like_matches(&a.to_lowercase(), &pattern.to_lowercase())
            }
        }
        _ => false,
    };
    match op {
        GraphqlOp::Eq => actual == expected,
        GraphqlOp::Ne => actual != expected,
        GraphqlOp::Gt => matches!(ordering(), Some(std::cmp::Ordering::Greater)),
        GraphqlOp::Gte => matches!(
            ordering(),
            Some(std::cmp::Ordering::Greater) | Some(std::cmp::Ordering::Equal)
        ),
        GraphqlOp::Lt => matches!(ordering(), Some(std::cmp::Ordering::Less)),
        GraphqlOp::Lte => matches!(
            ordering(),
            Some(std::cmp::Ordering::Less) | Some(std::cmp::Ordering::Equal)
        ),
        GraphqlOp::In => contains(),
        GraphqlOp::NotIn => !contains(),
        GraphqlOp::Like => text_match(true),
        GraphqlOp::ILike => text_match(false),
        GraphqlOp::IsNull => actual.is_null(),
        GraphqlOp::IsNotNull => !actual.is_null(),
    }
}

/// LIKE anchors decide the shape of the test: `%foo%` is a substring,
/// `foo%` a prefix, `%foo` a suffix, and a bare `foo` an exact match.
/// Collapsing all four to `contains` would match rows the server excludes.
/// A backslash-escaped `%`, `_` or `\` is the character itself; an interior
/// unescaped `%` or `_` is compared literally — narrower than the server,
/// which is the safe direction to be wrong in.
fn like_matches(text: &str, pattern: &str) -> bool {
    let leading = pattern.starts_with('%');
    let body = if leading { &pattern[1..] } else { pattern };
    // A final `%` is an anchor unless an odd run of backslashes escapes it.
    let trailing = body.ends_with('%')
        && body[..body.len() - 1]
            .chars()
            .rev()
            .take_while(|c| *c == '\\')
            .count()
            % 2
            == 0;
    let body = if trailing {
        &body[..body.len() - 1]
    } else {
        body
    };
    let core = unescape_like(body);
    match (leading, trailing) {
        (true, true) => text.contains(&core),
        (true, false) => text.ends_with(&core),
        (false, true) => text.starts_with(&core),
        (false, false) => text == core,
    }
}
