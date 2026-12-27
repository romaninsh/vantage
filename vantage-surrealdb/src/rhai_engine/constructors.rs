//! Constructor functions for the SurrealDB Rhai DSL.
//!
//! The free functions here are registered in the `surreal::` namespace, so a
//! script writes `surreal::avg(..)` where a doc below says `avg(..)`. The
//! methods (`.map`, `.when`, ..) are called on their receiver as written.

use crate::AnySurrealType;
use crate::Expr;
use crate::identifier::Identifier;
use crate::primitives;
use crate::sum::Fx;
use chrono::TimeDelta;
use vantage_expressions::{Expression, Expressive, ExpressiveEnum};
use vantage_rhai::rhai;
use vantage_rhai::rhai::{Array, FnPtr, NativeCallContext};
use vantage_types::temporal::duration;

use super::operators::to_expr;
use super::types::RhaiCase;
use super::{RhaiExpr, RhaiIdent};

/// Extract Expression from a Dynamic that is either RhaiExpr or RhaiIdent.
pub fn unwrap_expr(val: rhai::Dynamic) -> Result<Expr, Box<rhai::EvalAltResult>> {
    if let Some(e) = val.clone().try_cast::<RhaiExpr>() {
        Ok(e.0)
    } else if let Some(i) = val.clone().try_cast::<RhaiIdent>() {
        Ok(i.0.expr())
    } else {
        Err(super::convert::rhai_err(format!(
            "expected Expr or Ident, got '{}'",
            val.type_name()
        )))
    }
}

// ── Ident constructors ─────────────────────────────────────────────────

pub fn make_rhai_ident(name: &str) -> RhaiIdent {
    RhaiIdent(Identifier::new(name))
}

pub fn ident_dot(id: Identifier, field: &str) -> RhaiIdent {
    RhaiIdent(Identifier::new(format!(
        "{}.{}",
        id.expr().preview(),
        field
    )))
}

pub fn ident_as_alias(id: Identifier, alias: &str) -> Expr {
    Expression::new(
        "{} AS {}",
        vec![
            ExpressiveEnum::Nested(id.expr()),
            ExpressiveEnum::Nested(Identifier::new(alias).expr()),
        ],
    )
}

/// Field access on an identifier (the string `[...]` indexer):
/// `ident("batch")["name"]` → the path `batch.name`, each segment escaped
/// separately. Joining into a single `Identifier` would render the whole
/// path as one ⟨batch.name⟩-escaped name — a literal field lookup, not a
/// record-link traversal.
pub fn ident_index(id: Identifier, col: &str) -> RhaiExpr {
    RhaiExpr(id.dot(col))
}

pub fn expr_as_alias(e: Expr, alias: &str) -> Expr {
    Expression::new(
        "{} AS {}",
        vec![
            ExpressiveEnum::Nested(e),
            ExpressiveEnum::Nested(Identifier::new(alias).expr()),
        ],
    )
}

// ── Expr constructors ──────────────────────────────────────────────────

pub fn make_expr0(template: &str) -> RhaiExpr {
    RhaiExpr(Expression::new(template, vec![]))
}

/// An expression or identifier as it is; a string, int, float or bool as a
/// bound value, never SurrealQL text. `None` for any other type.
fn to_param(a: &rhai::Dynamic) -> Option<ExpressiveEnum<AnySurrealType>> {
    if let Some(e) = a.clone().try_cast::<RhaiExpr>() {
        Some(ExpressiveEnum::Nested(e.0))
    } else if let Some(i) = a.clone().try_cast::<RhaiIdent>() {
        Some(ExpressiveEnum::Nested(i.0.expr()))
    } else if let Some(v) = a.clone().try_cast::<i64>() {
        Some(ExpressiveEnum::Scalar(AnySurrealType::from(v)))
    } else if let Some(v) = a.clone().try_cast::<f64>() {
        Some(ExpressiveEnum::Scalar(AnySurrealType::from(v)))
    } else if let Some(v) = a.clone().try_cast::<bool>() {
        Some(ExpressiveEnum::Scalar(AnySurrealType::from(v)))
    } else if let Some(v) = a.clone().try_cast::<rhai::ImmutableString>() {
        Some(ExpressiveEnum::Scalar(AnySurrealType::from(v.to_string())))
    } else {
        a.clone()
            .try_cast::<String>()
            .map(|v| ExpressiveEnum::Scalar(AnySurrealType::from(v)))
    }
}

/// `surreal::expr(template, args)`. A `Duration` is bound in its carrier form;
/// the driver turns it into its own type.
pub fn make_expr(template: &str, args: Array) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let params: Result<Vec<ExpressiveEnum<AnySurrealType>>, _> = args
        .iter()
        .map(|a| {
            if let Some(length) = a.clone().try_cast::<TimeDelta>() {
                return Ok(ExpressiveEnum::Scalar(AnySurrealType::from(duration(
                    &length,
                ))));
            }
            to_param(a).ok_or_else(|| {
                super::convert::rhai_err(format!(
                    "expr: unsupported param type '{}'",
                    a.type_name()
                ))
            })
        })
        .collect();
    Ok(RhaiExpr(Expression::new(template, params?)))
}

// ── Text joining ───────────────────────────────────────────────────────

/// One `concat` / `concat_ws` argument as an expression; `what` names it in
/// the error. A number or bool is bound as its text: SurrealDB would write
/// a float as `1.5f`.
fn concat_arg(a: &rhai::Dynamic, func: &str, what: &str) -> Result<Expr, Box<rhai::EvalAltResult>> {
    let as_text = if let Some(v) = a.clone().try_cast::<i64>() {
        Some(v.to_string())
    } else if let Some(v) = a.clone().try_cast::<f64>() {
        Some(v.to_string())
    } else {
        a.clone().try_cast::<bool>().map(|v| v.to_string())
    };
    let a = &as_text.map_or_else(|| a.clone(), rhai::Dynamic::from);
    match to_param(a) {
        Some(ExpressiveEnum::Nested(e)) => Ok(e),
        Some(scalar) => Ok(Expression::new("{}", vec![scalar])),
        None => Err(super::convert::rhai_err(format!(
            "surreal::{func}: {what} is a {}; expected surreal::ident, an expression, a string, number or bool",
            a.type_name()
        ))),
    }
}

fn concat_parts(parts: &Array, func: &str) -> Result<Vec<Expr>, Box<rhai::EvalAltResult>> {
    if parts.is_empty() {
        return Err(super::convert::rhai_err(format!(
            "surreal::{func} needs at least one part"
        )));
    }
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| concat_arg(p, func, &format!("the part at position {}", i + 1)))
        .collect()
}

/// `concat(parts)` → `string::concat(a, b, ..)`, NONE when a part is NONE or
/// NULL, as a NULL part makes SQL's concat NULL. SurrealDB would otherwise
/// write the part as the text `NONE`. The parts go into a closure call, so
/// each is evaluated once.
pub fn fn_concat(parts: Array) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let parts = concat_parts(&parts, "concat")?;
    let picks = (0..parts.len())
        .map(|i| format!("$p[{i}]"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(RhaiExpr(Expression::new(
        format!(
            "(|$p| IF $p.any(|$v| $v = NONE OR $v = NULL) THEN NONE ELSE string::concat({picks}) END)([{{}}])"
        ),
        vec![ExpressiveEnum::Nested(Expression::from_vec(parts, ", "))],
    )))
}

/// `concat_ws(sep, parts)` → `array::join` over the parts that are not NONE
/// or NULL.
pub fn fn_concat_ws(
    sep: rhai::Dynamic,
    parts: Array,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let sep = concat_arg(&sep, "concat_ws", "the separator")?;
    let parts = Expression::from_vec(concat_parts(&parts, "concat_ws")?, ", ");
    Ok(RhaiExpr(Expression::new(
        "array::join([{}][WHERE $this != NONE AND $this != NULL], {})",
        vec![ExpressiveEnum::Nested(parts), ExpressiveEnum::Nested(sep)],
    )))
}

// ── SurrealDB function call ────────────────────────────────────────────

pub fn make_fx(name: &str, args: Array) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let exprs: Result<Vec<Expr>, _> = args.into_iter().map(super::operators::to_expr).collect();
    Ok(RhaiExpr(Fx::new(name, exprs?).expr()))
}

// ── Aggregates ─────────────────────────────────────────────────────────

pub fn fn_count_expr() -> RhaiExpr {
    RhaiExpr(Expression::new("count()", vec![]))
}

pub fn fn_sum(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("math::sum", vec![unwrap_expr(arg)?]).expr(),
    ))
}

pub fn fn_min(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("math::min", vec![unwrap_expr(arg)?]).expr(),
    ))
}

pub fn fn_max(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("math::max", vec![unwrap_expr(arg)?]).expr(),
    ))
}

// ── Arithmetic ─────────────────────────────────────────────────────────

pub fn fn_mul(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(Expression::new(
        "({} * {})",
        vec![
            ExpressiveEnum::Nested(unwrap_expr(a)?),
            ExpressiveEnum::Nested(unwrap_expr(b)?),
        ],
    )))
}

pub fn fn_add(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(Expression::new(
        "({} + {})",
        vec![
            ExpressiveEnum::Nested(unwrap_expr(a)?),
            ExpressiveEnum::Nested(unwrap_expr(b)?),
        ],
    )))
}

pub fn fn_sub(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(Expression::new(
        "({} - {})",
        vec![
            ExpressiveEnum::Nested(unwrap_expr(a)?),
            ExpressiveEnum::Nested(unwrap_expr(b)?),
        ],
    )))
}

pub fn fn_div(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(Expression::new(
        "({} / {})",
        vec![
            ExpressiveEnum::Nested(unwrap_expr(a)?),
            ExpressiveEnum::Nested(unwrap_expr(b)?),
        ],
    )))
}

// ── Record ID constructor ──────────────────────────────────────────────

/// `type::record(table, id)` → a record id (SurrealDB 3's name for
/// `type::thing`). Both parts bind as parameters, never into the query text.
pub fn fn_thing(table: &str, id: &str) -> RhaiExpr {
    RhaiExpr(Expression::new(
        "type::record({}, {})",
        vec![
            ExpressiveEnum::Scalar(AnySurrealType::from(table.to_string())),
            ExpressiveEnum::Scalar(AnySurrealType::from(id.to_string())),
        ],
    ))
}

// ── Parameters: param(name) → $name ─────────────────────────────────────

/// `param("parent")` → `$parent`: any SurrealDB `$`-parameter or `LET`-bound
/// name (Rhai reserves `var`). The string indexer adds a field tail:
/// `param("parent")["id"]` → `$parent.id`.
pub fn fn_param(name: &str) -> RhaiExpr {
    RhaiExpr(crate::variable::Variable::new(name).expr())
}

/// `parent("field")` → `$parent.field` (sugar over [`fn_param`]).
pub fn fn_parent(field: &str) -> RhaiExpr {
    RhaiExpr(primitives::field(
        crate::variable::Variable::new("parent"),
        field,
    ))
}

/// `parent()` → `$parent` (sugar over [`fn_param`]).
pub fn fn_parent_bare() -> RhaiExpr {
    fn_param("parent")
}

// ── SurrealDB namespaced functions ─────────────────────────────────────

pub fn fn_array_group(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("array::group", vec![unwrap_expr(arg)?]).expr(),
    ))
}

pub fn fn_time_now() -> RhaiExpr {
    RhaiExpr(Expression::new("time::now()", vec![]))
}

pub fn fn_string_len(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("string::len", vec![unwrap_expr(arg)?]).expr(),
    ))
}

pub fn fn_type_float(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("type::float", vec![unwrap_expr(arg)?]).expr(),
    ))
}

pub fn fn_type_int(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(
        Fx::new("type::int", vec![unwrap_expr(arg)?]).expr(),
    ))
}

// ── Shared vocabulary (same names as vantage-sql) ───────────────────────

/// `count(expr)` → `count(expr)` (arg overload of the zero-arg `count()`).
pub fn fn_count_of(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::count_of(unwrap_expr(arg)?)))
}

/// `count_distinct(expr)` → `count(array::distinct(expr))`.
pub fn fn_count_distinct(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::count_distinct(unwrap_expr(arg)?)))
}

/// `avg(expr)` → `math::mean(expr)`.
pub fn fn_avg(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::avg(unwrap_expr(arg)?)))
}

/// `round(expr)` → `math::round(expr)`.
pub fn fn_round(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::round(unwrap_expr(arg)?)))
}

/// `round(expr, places)` → `math::fixed(expr, places)` (round to N decimals).
pub fn fn_round_to(arg: rhai::Dynamic, places: i64) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::round_to(unwrap_expr(arg)?, places)))
}

// ── Scalar and collection functions ─────────────────────────────────────

/// `first(expr)` → `array::first(expr)`.
pub fn fn_first(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::first(unwrap_expr(arg)?)))
}

/// `len(expr)` → `array::len(expr)`.
pub fn fn_len(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::len(unwrap_expr(arg)?)))
}

/// `stddev(expr)` → `math::stddev(expr)`.
pub fn fn_stddev(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::stddev(unwrap_expr(arg)?)))
}

/// `median(expr)` → `math::median(expr)`.
pub fn fn_median(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::median(unwrap_expr(arg)?)))
}

/// `lower(expr)` → `string::lowercase(expr)`.
pub fn fn_lower(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::lower(unwrap_expr(arg)?)))
}

/// `words(expr)` → `string::words(expr)`.
pub fn fn_words(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::words(unwrap_expr(arg)?)))
}

/// `object_entries(expr)` → `object::entries(expr)`.
pub fn fn_object_entries(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::object_entries(unwrap_expr(arg)?)))
}

/// `object_values(expr)` → `object::values(expr)`.
pub fn fn_object_values(arg: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::object_values(unwrap_expr(arg)?)))
}

/// `time_group(expr, unit)` → `time::group(expr, $unit)` (unit bound as a parameter).
pub fn fn_time_group(arg: rhai::Dynamic, unit: &str) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::time_group(unwrap_expr(arg)?, unit)))
}

/// `similarity(expr, term)` → `string::similarity::jaro_winkler(expr, $term)` (term bound).
pub fn fn_similarity(arg: rhai::Dynamic, term: &str) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::similarity(unwrap_expr(arg)?, term)))
}

/// `coalesce(a, b)` → `(a ?? b)`.
pub fn fn_coalesce(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::coalesce(to_expr(a)?, to_expr(b)?)))
}

/// `json(expr, key)` → `expr["key"]`: field `key` of the object `expr`
/// holds. The key is written into the query, so it is letters, digits,
/// `_`, `-` and `@` (`de_DE`, `sr@latin`).
pub(crate) fn fn_json(
    expr: rhai::Dynamic,
    key: &str,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '@'));
    if !plain {
        return Err(super::convert::rhai_err(format!(
            "surreal::json keys are letters, digits, `_`, `-` and `@`; got {key:?}"
        )));
    }
    Ok(RhaiExpr(Expression::new(
        format!("{{}}[\"{key}\"]"),
        vec![ExpressiveEnum::Nested(unwrap_expr(expr)?)],
    )))
}

/// `nullif(a, b)` → `IF a = b THEN NONE ELSE a END`.
pub fn fn_nullif(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::nullif(to_expr(a)?, to_expr(b)?)))
}

/// `cast(expr, "int"|"float"|"string"|"decimal"|"datetime"|…)` → `type::<ty>(expr)`.
pub fn fn_cast(e: rhai::Dynamic, ty: &str) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::cast(to_expr(e)?, ty)))
}

/// `date_format(expr, fmt)` → `time::format(expr, "fmt")`.
pub fn fn_date_format(e: rhai::Dynamic, fmt: &str) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::date_format(to_expr(e)?, fmt)))
}

// ── Graph traversal: surreal::graph(surreal::me, "edge", …) / recurse ───

/// Field access on an expression (the string `[...]` indexer): `{expr}.{col}`.
pub fn expr_index(e: Expr, col: &str) -> Expr {
    primitives::field(e, col)
}

/// Element access on an expression (the integer `[...]` indexer): `{expr}[n]`.
pub fn expr_index_at(e: Expr, n: i64) -> Expr {
    primitives::index_at(e, n)
}

fn dyn_segment(d: &rhai::Dynamic) -> Option<String> {
    if let Some(s) = d.clone().try_cast::<rhai::ImmutableString>() {
        Some(s.to_string())
    } else {
        d.clone().try_cast::<String>()
    }
}

fn dyn_is_anchor(d: &rhai::Dynamic) -> bool {
    d.is::<RhaiExpr>() || d.is::<RhaiIdent>()
}

/// `surreal::graph(surreal::me, "edge", "table", …)`: a graph path. Exactly
/// one argument, first or last, is the anchor (`surreal::me` or a nested
/// `graph`); the rest are edge/table names. Anchor first walks outward
/// (`->edge->table`), anchor last walks inward (`<-edge<-table`).
pub fn graph_impl(args: Vec<rhai::Dynamic>) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let n = args.len();
    let mut anchor_idx = None;
    for (i, a) in args.iter().enumerate() {
        if dyn_is_anchor(a) {
            if anchor_idx.is_some() {
                return Err(super::convert::rhai_err(
                    "graph: expected exactly one anchor (`surreal::me` or a sub-graph)".to_string(),
                ));
            }
            anchor_idx = Some(i);
        }
    }
    let ai = anchor_idx.ok_or_else(|| {
        super::convert::rhai_err(
            "graph: missing anchor — pass `surreal::me` or a sub-graph".to_string(),
        )
    })?;

    let collect = |slice: &[rhai::Dynamic]| -> Result<Vec<String>, Box<rhai::EvalAltResult>> {
        slice
            .iter()
            .map(|d| {
                dyn_segment(d).ok_or_else(|| {
                    super::convert::rhai_err(format!(
                        "graph: edge/table must be a string, got '{}'",
                        d.type_name()
                    ))
                })
            })
            .collect()
    };

    if ai == 0 {
        let segs = collect(&args[1..])?;
        Ok(RhaiExpr(primitives::graph_out(
            unwrap_expr(args[0].clone())?,
            &segs,
        )))
    } else if ai == n - 1 {
        let mut segs = collect(&args[..n - 1])?;
        segs.reverse();
        Ok(RhaiExpr(primitives::graph_in(
            unwrap_expr(args[n - 1].clone())?,
            &segs,
        )))
    } else {
        Err(super::convert::rhai_err(
            "graph: `surreal::me` (the anchor) must be the first or last argument".to_string(),
        ))
    }
}

pub fn fn_graph2(a: rhai::Dynamic, b: rhai::Dynamic) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b])
}

pub fn fn_graph3(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
    c: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b, c])
}

pub fn fn_graph4(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
    c: rhai::Dynamic,
    d: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b, c, d])
}

pub fn fn_graph5(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
    c: rhai::Dynamic,
    d: rhai::Dynamic,
    e: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b, c, d, e])
}

pub fn fn_graph6(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
    c: rhai::Dynamic,
    d: rhai::Dynamic,
    e: rhai::Dynamic,
    f: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b, c, d, e, f])
}

pub fn fn_graph7(
    a: rhai::Dynamic,
    b: rhai::Dynamic,
    c: rhai::Dynamic,
    d: rhai::Dynamic,
    e: rhai::Dynamic,
    f: rhai::Dynamic,
    g: rhai::Dynamic,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    graph_impl(vec![a, b, c, d, e, f, g])
}

/// `recurse(path, min, max)` → `@.{min..max}(path)`.
pub fn fn_recurse(
    path: rhai::Dynamic,
    min: i64,
    max: i64,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    Ok(RhaiExpr(primitives::recurse(unwrap_expr(path)?, min, max)))
}

// ── Embedded-array closures ─────────────────────────────────────────────
//
// The native closure runs once over `$name` placeholders, so its body builds
// SurrealQL. The names are engine-chosen: Rhai locals can't carry a `$`.

/// `expr.map(|item| body)` → `{expr}.map(|$value| {body})`.
pub fn fn_map(
    ctx: NativeCallContext,
    this: rhai::Dynamic,
    f: FnPtr,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let item = RhaiExpr(primitives::closure_param("value"));
    let body: rhai::Dynamic = f.call_within_context(&ctx, (item,))?;
    Ok(RhaiExpr(primitives::array_map(
        unwrap_expr(this)?,
        &["value"],
        to_expr(body)?,
    )))
}

/// `expr.fold(init, |acc, item| body)` → `{expr}.fold({init}, |$acc, $value| {body})`.
pub fn fn_fold(
    ctx: NativeCallContext,
    this: rhai::Dynamic,
    init: rhai::Dynamic,
    f: FnPtr,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let acc = RhaiExpr(primitives::closure_param("acc"));
    let item = RhaiExpr(primitives::closure_param("value"));
    let body: rhai::Dynamic = f.call_within_context(&ctx, (acc, item))?;
    Ok(RhaiExpr(primitives::array_fold(
        unwrap_expr(this)?,
        to_expr(init)?,
        &["acc", "value"],
        to_expr(body)?,
    )))
}

/// `expr.filter(|item| body)` → `{expr}.filter(|$value| {body})`.
pub fn fn_filter(
    ctx: NativeCallContext,
    this: rhai::Dynamic,
    f: FnPtr,
) -> Result<RhaiExpr, Box<rhai::EvalAltResult>> {
    let item = RhaiExpr(primitives::closure_param("value"));
    let body: rhai::Dynamic = f.call_within_context(&ctx, (item,))?;
    Ok(RhaiExpr(primitives::array_filter(
        unwrap_expr(this)?,
        &["value"],
        to_expr(body)?,
    )))
}

// ── case_when().when().else_().expr() → IF … THEN … ELSE … END ──────────

pub fn fn_case_new() -> RhaiCase {
    RhaiCase(primitives::Case::new())
}

pub fn fn_case_when(
    c: RhaiCase,
    cond: rhai::Dynamic,
    then: rhai::Dynamic,
) -> Result<RhaiCase, Box<rhai::EvalAltResult>> {
    Ok(RhaiCase(c.0.when(to_expr(cond)?, to_expr(then)?)))
}

pub fn fn_case_else(
    c: RhaiCase,
    value: rhai::Dynamic,
) -> Result<RhaiCase, Box<rhai::EvalAltResult>> {
    Ok(RhaiCase(c.0.else_(to_expr(value)?)))
}

pub fn fn_case_expr(c: RhaiCase) -> RhaiExpr {
    RhaiExpr(c.0.expr())
}
