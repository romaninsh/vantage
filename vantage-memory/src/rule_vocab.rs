//! The memory rule vocabulary: `table.where(|t| t.ref(rel).where(..).exists())`
//! and `!…exists()` on a rule script's table, lowered to a
//! [`MemoryCondition::DeferredIn`]: the parent's key `IN` (or `NOT IN`) the
//! key of the relation's target rows, the target built by its relation, so
//! its own rules apply. A contained relation is lowered to a
//! [`MemoryCondition::Contains`] on the column holding its records. `or()`,
//! `and()` and `t.where(..)` are SQL's: here they fail the rule's load.

use ciborium::Value as CborValue;
use vantage_core::{Result, error};
use vantage_rhai::rhai::{Array, Dynamic, Engine, EvalAltResult, FnPtr, NativeCallContext};
use vantage_table::table::{Aggregate, RelationQuery, Table};
use vantage_table::traits::table_source::TableSource;
use vantage_types::EmptyEntity;
use vantage_vista::rhai::{RuleHandle, condition_arg, register_null};
use vantage_vista::{FilterOp, ReferenceKind};

use crate::duration::operands;
use crate::typed::convert::duration_columns;
use crate::{MemoryCondition, MemoryDB};

type Typed = Table<MemoryDB, EmptyEntity>;
type Rhai<R> = std::result::Result<R, Box<EvalAltResult>>;

const ONLY_EXISTS: &str = "memory rules take `exists()` over a relation";

/// What the SQL-only parts of a closure fail with: scenario tests run on
/// memory, and dropping a branch would change who sees what.
const NO_OR: &str =
    "or() isn't supported in scenario tests; check a rule using it with an access test";
const NO_AND: &str = "and() isn't supported in scenario tests; chain `.where(|t| …)` calls instead";
const NO_ROW_WHERE: &str = "t.where() isn't supported in scenario tests; narrow the table \
                            with `table.where(column, value)` instead";

/// `t` in a rule's `where(|t| …)` closure: the table as narrowed so far.
#[derive(Clone)]
struct RuleTable(Typed);

/// `t.ref(rel)` and the `where`s on it so far.
#[derive(Clone)]
struct RuleRelation {
    parent: Typed,
    relation: String,
    wheres: Vec<(String, FilterOp, CborValue)>,
}

impl RuleRelation {
    /// The relation's records held in a column of the parent row, when it is
    /// a contained relation: the condition on the parent that any of them
    /// (its one, for `contains_one`) meets every `where`.
    fn contained(&self) -> Option<Result<MemoryCondition>> {
        let rel = self.parent.contained_relation(&self.relation)?;
        let target = rel.build_target(self.parent.data_source().clone());
        // A record that declares no columns (one from YAML) takes any field.
        let declared = !target.columns().is_empty();
        let durations = duration_columns(&target);
        let mut conditions = Vec::with_capacity(self.wheres.len());
        for (column, op, value) in &self.wheres {
            if declared && !target.columns().contains_key(column) {
                return Some(Err(error!(
                    format!("relation `{}` has no column `{column}`", self.relation),
                    relation = self.relation.clone(),
                    column = column.clone()
                )));
            }
            let condition = refuse_blank(column, value, &durations).and_then(|()| {
                operands(MemoryCondition::cmp(column, *op, value.clone()), &durations)
            });
            match condition {
                Ok(condition) => conditions.push(condition),
                Err(e) => return Some(Err(e)),
            }
        }
        Some(Ok(MemoryCondition::Contains {
            path: rel.host_column().to_string(),
            many: rel.kind() == ReferenceKind::ContainsMany,
            conditions,
        }))
    }
}

/// Refuses empty text, also in a list, as a rule's value for one of `durations`: read as null it
/// would match the rows without a length.
fn refuse_blank(column: &str, value: &CborValue, durations: &[String]) -> Result<()> {
    let is_blank = |value: &CborValue| value.as_text().is_some_and(str::is_empty);
    let given = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    if durations.iter().any(|d| d == column) && given.iter().any(is_blank) {
        return Err(error!(format!(
            "where({column}): the value is empty; use null() to match NULL"
        ))
        .mark_incorrect_usage());
    }
    Ok(())
}

/// `….exists()`, or its negation: what a closure returns.
#[derive(Clone)]
struct RelationTest {
    relation: RuleRelation,
    negated: bool,
}

impl RuleRelation {
    fn narrow(&self, column: &str, op: FilterOp, value: Dynamic) -> Rhai<Self> {
        let value = condition_arg(column, op, value)?;
        let mut narrowed = self.clone();
        narrowed.wheres.push((column.to_string(), op, value));
        Ok(narrowed)
    }
}

impl RelationTest {
    /// The condition on the parent, and how it reads for people.
    fn lower(&self) -> Result<(MemoryCondition, String)> {
        if let Some(contained) = self.relation.contained() {
            let contained = contained?;
            let preview = contained.describe();
            return Ok(match self.negated {
                true => (
                    MemoryCondition::Not(Box::new(contained)),
                    format!("NOT {preview}"),
                ),
                false => (contained, preview),
            });
        }
        let RuleRelation {
            parent,
            relation,
            wheres,
        } = &self.relation;
        parent.check_relation(
            &RelationQuery::<MemoryCondition>::new(relation),
            &Aggregate::Exists,
        )?;
        // The rows are matched by one parent column; the other keys would be
        // dropped.
        let mut keys = parent.ref_keys(relation)?.into_iter();
        let key = keys
            .next()
            .ok_or_else(|| error!("Reference has no join key", relation = relation.clone()))?;
        if keys.next().is_some() {
            return Err(error!(
                format!("a memory row rule over `{relation}` can't join it by more than one key"),
                relation = relation.clone()
            ));
        }
        let mut child = parent.get_ref_target_erased(relation)?;
        let to = key.to.unwrap_or_else(|| child.id_field_name());
        let durations = duration_columns(&child);
        let mut described = Vec::with_capacity(wheres.len());
        for (column, op, value) in wheres {
            if !child.columns().contains_key(column) && *column != child.id_field_name() {
                return Err(error!(
                    format!(
                        "relation `{relation}` has no column `{column}` (table `{}`)",
                        child.table_name()
                    ),
                    relation = relation.clone(),
                    column = column.clone()
                ));
            }
            refuse_blank(column, value, &durations)?;
            let condition = MemoryCondition::cmp(column, *op, value.clone());
            described.push(condition.describe());
            child.add_condition(condition);
        }
        let within = parent
            .data_source()
            .related_in_condition(&key.from, &child, &to);
        let (condition, verb) = if self.negated {
            (MemoryCondition::Not(Box::new(within)), "NOT IN")
        } else {
            (within, "IN")
        };
        let mut preview = format!("{} {verb} {relation}.{to}", key.from);
        if !described.is_empty() {
            preview.push_str(&format!(" where {}", described.join(" AND ")));
        }
        Ok((condition, preview))
    }
}

/// Register `where(|t| …)` (alias `where_expr`) on a rule script's table
/// for memory tables, and the relation vocabulary its closure uses:
/// `t.ref(rel)`, `where(column, value)`, `where(column, op, value)`,
/// `exists()` and `!`. Other aggregates are refused. Register it after
/// [`register_rule_vocab`](vantage_vista::rhai::register_rule_vocab).
pub fn register_memory_rule_vocab(engine: &mut Engine) {
    engine.register_type_with_name::<RuleTable>("Table");
    engine.register_type_with_name::<RuleRelation>("Relation");
    engine.register_type_with_name::<RelationTest>("RelationTest");
    register_null(engine);

    engine.register_fn(
        "ref",
        |t: &mut RuleTable, name: &str| -> Rhai<RuleRelation> {
            if t.0.contained_relation(name).is_none() {
                t.0.ref_cardinality(name)
                    .map_err(|_| format!("`{}` has no relation `{name}`", t.0.table_name()))?;
            }
            Ok(RuleRelation {
                parent: t.0.clone(),
                relation: name.to_string(),
                wheres: Vec::new(),
            })
        },
    );
    engine.register_fn(
        "where",
        |r: &mut RuleRelation, column: &str, value: Dynamic| r.narrow(column, FilterOp::Eq, value),
    );
    engine.register_fn(
        "where",
        |r: &mut RuleRelation, column: &str, op: &str, value: Dynamic| -> Rhai<RuleRelation> {
            let filter = FilterOp::parse(op).ok_or_else(|| {
                format!(
                    "unknown operator \"{op}\" in where \
                     (expected eq/ne/gt/gte/lt/lte/in/not_in/like/is/is_not)"
                )
            })?;
            r.narrow(column, filter, value)
        },
    );
    engine.register_fn("exists", |r: &mut RuleRelation| RelationTest {
        relation: r.clone(),
        negated: false,
    });
    engine.register_fn("!", |t: RelationTest| RelationTest {
        negated: !t.negated,
        ..t
    });

    let refuse = |_: &mut RuleRelation| -> Rhai<Dynamic> { Err(ONLY_EXISTS.into()) };
    engine.register_fn("count", refuse);
    for name in ["sum", "min", "max", "avg", "first", "field", "join_json"] {
        engine.register_fn(name, |_: &mut RuleRelation, _: &str| -> Rhai<Dynamic> {
            Err(ONLY_EXISTS.into())
        });
    }
    engine.register_fn(
        "join_concat",
        |_: &mut RuleRelation, _: &str, _: &str| -> Rhai<Dynamic> { Err(ONLY_EXISTS.into()) },
    );

    for (name, message) in [("or", NO_OR), ("and", NO_AND)] {
        macro_rules! refuse {
            ($($arg:ident)*) => {
                engine.register_fn(name, move |$($arg: Dynamic),*| -> Rhai<Dynamic> {
                    let _ = ($($arg),*);
                    Err(message.into())
                });
            };
        }
        engine.register_fn(name, move |_: Array| -> Rhai<Dynamic> {
            Err(message.into())
        });
        refuse!(a);
        refuse!(a b);
        refuse!(a b c);
        refuse!(a b c d);
        refuse!(a b c d e);
        refuse!(a b c d e f);
        refuse!(a b c d e f g);
        refuse!(a b c d e f g h);
    }
    engine.register_fn(
        "where",
        |_: &mut RuleTable, _: &str, _: Dynamic| -> Rhai<Dynamic> { Err(NO_ROW_WHERE.into()) },
    );
    engine.register_fn(
        "where",
        |_: &mut RuleTable, _: &str, _: &str, _: Dynamic| -> Rhai<Dynamic> {
            Err(NO_ROW_WHERE.into())
        },
    );

    for verb in ["where", "where_expr"] {
        engine.register_fn(
            verb,
            move |ctx: NativeCallContext, h: &mut RuleHandle, f: FnPtr| -> Rhai<RuleHandle> {
                let table = h
                    .native_table()
                    .and_then(|t| t.downcast::<Typed>().ok())
                    .ok_or_else(|| format!("`{verb}(|t| …)` here needs a memory table"))?;
                let test: Dynamic = f.call_within_context(&ctx, (RuleTable(*table),))?;
                let test = test.try_cast::<RelationTest>().ok_or_else(|| {
                    format!(
                        "a memory rule's `{verb}` closure returns `t.ref(…)….exists()` \
                         or `!t.ref(…)….exists()`"
                    )
                })?;
                let (condition, preview) = test.lower().map_err(|e| e.to_string())?;
                h.native_condition(Box::new(condition), preview)
                    .map_err(|e| e.to_string())?;
                Ok(h.clone())
            },
        );
    }
}

/// `table` as the `t` a data script's `where(|t| …)` closure gets, for the
/// vocabulary [`register_memory_rule_vocab`] registers.
pub(crate) fn script_table(table: Typed) -> Dynamic {
    Dynamic::from(RuleTable(table))
}

/// What such a closure returned, as the condition it narrows by, and how
/// it reads for people.
pub(crate) fn script_condition(expr: Dynamic) -> Result<(MemoryCondition, String)> {
    let test = expr.try_cast::<RelationTest>().ok_or_else(|| {
        error!("a memory `where(|t| …)` closure returns `t.ref(…)….exists()` or its `!`")
    })?;
    test.lower()
}
