//! Filter conditions both layers compile to.

use std::sync::Arc;

use ciborium::Value as CborValue;
use futures_core::future::BoxFuture;
use vantage_core::{Result, error};
use vantage_expressions::traits::expressive::{DeferredFn, ExpressiveEnum};
use vantage_types::Record;
use vantage_types::temporal::{TAG_DURATION, as_duration};
use vantage_vista::{FilterOp, operand_text};

use super::compare::{cmp_values, like, lookup, text_of, typed_for, values_eq};
use crate::duration::{compared_lengths, left_out, settle, unreadable};
use crate::{AnyMemoryType, MemoryDB};

/// Reads the values a [`MemoryCondition::DeferredIn`] matches, through the
/// `MemoryDB` evaluating the condition: inside a transaction, its copy.
pub type RelatedRead =
    Arc<dyn Fn(&MemoryDB) -> BoxFuture<'static, Result<Vec<CborValue>>> + Send + Sync>;

#[derive(Clone)]
pub enum MemoryCondition {
    /// `path op value`. For `InSet` / `NotInSet`, `value` is an array.
    Cmp {
        path: String,
        op: FilterOp,
        value: CborValue,
    },
    /// Case-insensitive substring over the text or number cells `columns`
    /// names, or every cell when `columns` is empty.
    Search {
        text: String,
        columns: Vec<String>,
    },
    And(Vec<MemoryCondition>),
    Or(Vec<MemoryCondition>),
    Not(Box<MemoryCondition>),
    /// A bare column reference, valid only as an order key.
    Column(String),
    /// Resolved before evaluation into `Cmp { op: InSet }`. The payload is
    /// a CBOR array `[Text(path), Array(values)]`.
    Deferred(DeferredFn<AnyMemoryType>),
    /// `path IN (values)` over another table's rows (traversal's
    /// `fk IN (parent ids)`), read when the condition is resolved, by the
    /// `MemoryDB` resolving it. Resolved into `Cmp { op: InSet }`.
    DeferredIn {
        path: String,
        read: RelatedRead,
    },
    /// A record contained at `path` meets every one of `conditions`: any
    /// map of the array there when `many`, else the map there.
    Contains {
        path: String,
        many: bool,
        conditions: Vec<MemoryCondition>,
    },
}

impl MemoryCondition {
    pub fn cmp(path: impl Into<String>, op: FilterOp, value: impl Into<CborValue>) -> Self {
        Self::Cmp {
            path: path.into(),
            op,
            value: value.into(),
        }
    }

    /// A search for `text` over every cell.
    pub fn search(text: impl Into<String>) -> Self {
        Self::Search {
            text: text.into(),
            columns: Vec::new(),
        }
    }

    /// The condition as text for people: a shell's `preview` and the
    /// table source's `describe_condition`.
    pub(crate) fn describe(&self) -> String {
        let join = |list: &[MemoryCondition], sep: &str| {
            let parts: Vec<String> = list.iter().map(MemoryCondition::describe).collect();
            format!("({})", parts.join(sep))
        };
        match self {
            MemoryCondition::Cmp { path, op, value } => {
                format!("{path} {} {}", op.key_symbol(), render_value(value))
            }
            MemoryCondition::Search { text, .. } => format!("search {text:?}"),
            MemoryCondition::And(all) => join(all, " AND "),
            MemoryCondition::Or(any) => join(any, " OR "),
            MemoryCondition::Not(inner) => format!("NOT {}", inner.describe()),
            MemoryCondition::Column(name) => name.clone(),
            MemoryCondition::Deferred(_) => "<deferred>".to_string(),
            MemoryCondition::DeferredIn { path, .. } => format!("{path} IN <deferred>"),
            MemoryCondition::Contains {
                path, conditions, ..
            } if conditions.is_empty() => format!("{path} has a record"),
            MemoryCondition::Contains {
                path, conditions, ..
            } => format!("{path} has a record where {}", join(conditions, " AND ")),
        }
    }

    pub fn matches(&self, record: &Record<CborValue>) -> Result<bool> {
        Ok(match self {
            Self::Cmp { path, op, value } => cmp_matches(lookup(record, path), *op, value),
            Self::Search { text, columns } => search_matches(record, text, columns),
            Self::And(all) => all_match(all, record)?,
            Self::Or(any) => {
                // One that holds decides, even after one that can't be told.
                let mut in_doubt = None;
                for c in any {
                    match c.matches(record) {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(e) => in_doubt = in_doubt.or(Some(e)),
                    }
                }
                in_doubt.map_or(Ok(false), Err)?
            }
            Self::Not(inner) => !inner.matches(record)?,
            Self::Column(c) => {
                return Err(error!("A column reference is not a filter", column = c));
            }
            Self::Deferred(_) | Self::DeferredIn { .. } => {
                return Err(error!("Deferred condition used before resolve()"));
            }
            Self::Contains {
                path,
                many,
                conditions,
            } => {
                let held = match (lookup(record, path), many) {
                    (Some(CborValue::Array(items)), true) => items.iter().collect(),
                    (Some(one @ CborValue::Map(_)), false) => vec![one],
                    _ => Vec::new(),
                };
                let lengths = compared_lengths(conditions);
                let mut in_doubt = None;
                for item in held {
                    let CborValue::Map(entries) = item else {
                        continue;
                    };
                    let mut element: Record<CborValue> = entries
                        .iter()
                        .filter_map(|(k, v)| match k {
                            CborValue::Text(k) => Some((k.clone(), v.clone())),
                            _ => None,
                        })
                        .collect();
                    for column in &lengths {
                        if let Some(v) = element.get(*column).and_then(|c| settle(column, c)) {
                            element.insert(column.to_string(), v);
                        }
                    }
                    if let Some(e) = unreadable(&lengths, &element) {
                        if !left_out(conditions, &lengths, &element)? {
                            in_doubt = Some(e);
                        }
                    } else if all_match(conditions, &element)? {
                        return Ok(true);
                    }
                }
                // Only now: another record may have met them.
                match in_doubt {
                    Some(e) => return Err(e),
                    None => false,
                }
            }
        })
    }

    /// Resolve every deferred part of the tree; `db` does the reads of a
    /// `DeferredIn`.
    pub fn resolve(self, db: &MemoryDB) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            Ok(match self {
                Self::Deferred(d) => deferred_to_in_set(d).await?,
                Self::DeferredIn { path, read } => {
                    Self::cmp(path, FilterOp::InSet, CborValue::Array(read(db).await?))
                }
                Self::And(all) => Self::And(resolve_all(all, db).await?),
                Self::Or(any) => Self::Or(resolve_all(any, db).await?),
                Self::Not(inner) => Self::Not(Box::new(inner.resolve(db).await?)),
                Self::Contains {
                    path,
                    many,
                    conditions,
                } => Self::Contains {
                    path,
                    many,
                    conditions: resolve_all(conditions, db).await?,
                },
                other => other,
            })
        })
    }
}

/// One that doesn't hold decides, even after one that can't be told.
pub(super) fn all_match(
    conditions: &[MemoryCondition],
    record: &Record<CborValue>,
) -> Result<bool> {
    let mut in_doubt = None;
    for c in conditions {
        match c.matches(record) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(e) => in_doubt = in_doubt.or(Some(e)),
        }
    }
    in_doubt.map_or(Ok(true), Err)
}

async fn resolve_all(list: Vec<MemoryCondition>, db: &MemoryDB) -> Result<Vec<MemoryCondition>> {
    let mut out = Vec::with_capacity(list.len());
    for c in list {
        out.push(c.resolve(db).await?);
    }
    Ok(out)
}

async fn deferred_to_in_set(d: DeferredFn<AnyMemoryType>) -> Result<MemoryCondition> {
    let ExpressiveEnum::Scalar(any) = d.call().await? else {
        return Err(error!("Deferred condition produced a non-scalar"));
    };
    match any.into_value() {
        CborValue::Array(parts) if parts.len() == 2 => {
            let mut it = parts.into_iter();
            match (it.next(), it.next()) {
                (Some(CborValue::Text(path)), Some(values @ CborValue::Array(_))) => {
                    Ok(MemoryCondition::cmp(path, FilterOp::InSet, values))
                }
                _ => Err(error!("Deferred condition: expected [path, [values]]")),
            }
        }
        _ => Err(error!("Deferred condition: expected [path, [values]]")),
    }
}

/// A condition operand as a literal: text quoted, numbers, booleans and
/// durations (`2h45m`) bare, arrays bracketed.
fn render_value(value: &CborValue) -> String {
    match value {
        CborValue::Text(s) => format!("{s:?}"),
        CborValue::Integer(i) => i128::from(*i).to_string(),
        CborValue::Float(f) => f.to_string(),
        CborValue::Bool(b) => b.to_string(),
        CborValue::Null => "null".to_string(),
        CborValue::Tag(TAG_DURATION, _) => text_of(value).unwrap_or_else(|| format!("{value:?}")),
        CborValue::Array(items) => {
            let items: Vec<String> = items.iter().map(render_value).collect();
            format!("[{}]", items.join(", "))
        }
        other => format!("{other:?}"),
    }
}

fn in_set(cell: &CborValue, set: &CborValue) -> bool {
    match set {
        CborValue::Array(items) => items.iter().any(|v| values_eq(cell, v)),
        single => values_eq(cell, single),
    }
}

fn cmp_matches(cell: Option<&CborValue>, op: FilterOp, value: &CborValue) -> bool {
    let cell = cell.unwrap_or(&CborValue::Null);
    let null = matches!(cell, CborValue::Null);
    match op {
        FilterOp::Eq => values_eq(cell, value),
        // SQL's `!=`: neither side NULL. `IsNot` is the NULL-safe one.
        FilterOp::Ne => !null && !value.is_null() && !values_eq(cell, value),
        FilterOp::Is => values_eq(cell, value),
        FilterOp::IsNot => !values_eq(cell, value),
        FilterOp::InSet => in_set(cell, value),
        FilterOp::NotInSet => !in_set(cell, value),
        FilterOp::Like => {
            let pattern = operand_text(value);
            !null && text_of(cell).is_some_and(|t| like(&typed_for(cell, &pattern), &t))
        }
        // A sort places an unreadable length, but it is neither longer nor shorter than another.
        _ if [cell, value].into_iter().any(is_unreadable_length) => false,
        ordered => !null && cmp_values(cell, value).is_some_and(|o| ordered.matches_ordering(o)),
    }
}

fn is_unreadable_length(value: &CborValue) -> bool {
    matches!(value, CborValue::Tag(TAG_DURATION, _)) && as_duration(value).is_none()
}

/// Whether the text or number of a cell `columns` names (every cell when
/// `columns` is empty) holds `text`, case-insensitively.
pub(super) fn search_matches(record: &Record<CborValue>, text: &str, columns: &[String]) -> bool {
    let needle = text.to_lowercase();
    let found = |v: &CborValue| {
        text_of(v).is_some_and(|t| t.to_lowercase().contains(&*typed_for(v, &needle)))
    };
    if columns.is_empty() {
        record.values().any(found)
    } else {
        columns
            .iter()
            .filter_map(|column| lookup(record, column))
            .any(found)
    }
}
