//! What unit a duration has in a statement: a `TIME`, or a total's
//! microseconds. Each node of the expression tree says so by its template,
//! never by the SQL it renders to. A raw fragment without parameters is only
//! ever [`Unit::Plain`], and a template this file doesn't know, around a
//! duration, is [`Unit::Unknown`]. [`settle`] puts both sides of a comparison
//! in one unit before a statement is sent, and refuses what it can't follow.
//!
//! Not seen, so MySQL reads the digits:
//! - raw text without parameters, `SUM(len)` or `('2h')`
//! - a raw `Expression::new` sub-select over a declared column in Rust's
//!   `with_expression`, whose columns aren't marked
//! - a template declared a number type: it reads as that number, on purpose
//! - `derive_from` and `from_select`, which don't inherit units
//! - `db.execute` of a raw total, which gives microseconds
//! - a column whose real type isn't `TIME`
//! - a length compared with, or picked beside, a column that isn't declared a
//!   duration

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, VantageError, error};
use vantage_expressions::{Expression, ExpressiveEnum};
use vantage_types::temporal::{as_duration, duration_cell};

use super::is_length;
use crate::mysql::statements::select::render::{SELECT, SELECT_DISTINCT};
use crate::mysql::types::AnyMysqlType;

type Expr = Expression<AnyMysqlType>;
type Param = ExpressiveEnum<AnyMysqlType>;

/// A [`total`]. The comment tells it from any other number, and `DIV` cuts an
/// average to whole microseconds.
const TOTAL: &str = "(/* microseconds */ ({}) DIV 1)";

/// A [`length`]. [`settle`] takes the mark off.
const LENGTH: &str = "/* duration */ {}";

const MICROS: &str = "TIMESTAMPDIFF(MICROSECOND, TIMESTAMP'2000-01-01 00:00:00', \
                      ADDTIME(TIMESTAMP'2000-01-01 00:00:00', {}))";

/// What works where a duration's unit is lost.
pub(super) const INSTEAD: &str = "for a total use `table.sum(\"…\")` or `t.ref(\"…\").sum(\"…\")`, \
     and for each step sql::add, sub, mul, div, coalesce, round, case_when or window";

const AS_PARAMETER: &str = "write the duration it is compared with as a parameter, `{} > {}`";

const NUMBER: &str = "a bare number has no unit";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Not a duration, as far as the tree says.
    Plain,
    /// A `TIME`.
    Length,
    /// A number of microseconds.
    Total,
    /// Made from a duration in a way the tree doesn't say.
    Unknown,
}

/// `number`, an aggregate over [`micros`], as a total.
pub(crate) fn total(number: Expr) -> Expr {
    Expression::new(TOTAL, vec![ExpressiveEnum::Nested(number)])
}

/// `value` of a column declared a duration: a `TIME`, unless it is a total.
pub(crate) fn length(value: Expr) -> Expr {
    match unit(&value) {
        Unit::Plain => Expression::new(LENGTH, vec![ExpressiveEnum::Nested(value)]),
        _ => value,
    }
}

/// The microseconds of `length`, a `TIME` expression; a total is that
/// already.
pub(crate) fn micros(length: Expr) -> Expr {
    match unit(&length) {
        Unit::Total => length,
        _ => Expression::new(MICROS, vec![ExpressiveEnum::Nested(length)]),
    }
}

/// `expr` with each bare name that `unit_of_name` knows saying its unit. A
/// sub-select has names of its own.
#[cfg(feature = "vista")]
pub(crate) fn with_units(
    mut expr: Expr,
    unit_of_name: &dyn Fn(&str) -> Result<Unit>,
) -> Result<Expr> {
    if expr.parameters.is_empty() {
        return Ok(match unit_of_name(&expr.template)? {
            Unit::Length => length(expr),
            Unit::Total => total(expr),
            Unit::Plain | Unit::Unknown => expr,
        });
    }
    let named = match shape(&expr.template) {
        Shape::Total | Shape::Length | Shape::Micros | Shape::Select => 0,
        Shape::Same if expr.template == "{} AS {}" => 1,
        _ => expr.parameters.len(),
    };
    for param in expr.parameters.iter_mut().take(named) {
        if let ExpressiveEnum::Nested(inner) = param {
            *inner = with_units(std::mem::replace(inner, Expression::empty()), unit_of_name)?;
        }
    }
    Ok(expr)
}

/// How a node combines its parameters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Total,
    Length,
    Micros,
    Select,
    /// Brackets, a list, an alias, a window: its first parameter's value.
    Same,
    /// A branch of a `CASE`: its second parameter's value.
    When,
    /// Its parameters are compared, or one of them is picked.
    Compare,
    /// One parameter is compared with a name or a string in the template.
    CompareText,
    Pick,
    Case,
    /// `IF`: a condition, then what it picks from.
    If,
    /// `+` and `-`.
    Add,
    Multiply,
    Divide,
    /// An aggregate or rounding of the first parameter, which `TIME` does by
    /// its digits.
    Sum,
    /// Says something of a value whatever its unit.
    Counted,
    /// Reads a `TIME` as one, and gives text.
    OfTime,
    /// Reads a `TIME` as one, and gives a number.
    NumberOfTime,
    /// Moves its first parameter, a `TIME` or a datetime, by a `TIME`.
    Shift,
    /// Ends in a `WHERE`, `HAVING` or `ON`: its last parameter picks rows.
    Condition,
    /// `AND`, `OR`, `NOT`.
    Logic,
    Order,
    Match,
    Other,
}

fn shape(template: &str) -> Shape {
    match template {
        TOTAL => return Shape::Total,
        LENGTH => return Shape::Length,
        MICROS => return Shape::Micros,
        SELECT | SELECT_DISTINCT => return Shape::Select,
        "{} AS {}" | "{} FOR UPDATE" => return Shape::Same,
        _ => {}
    }
    match operator(template) {
        Shape::Other if compares_text(template) => Shape::CompareText,
        Shape::Other => called(template),
        shape => shape,
    }
}

/// The shape of a template that is all parameters and operators.
fn operator(template: &str) -> Shape {
    let mut bare: String = template
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | ','))
        .collect();
    bare.make_ascii_uppercase();
    // The arguments may be parameters each, or one list.
    while bare.ends_with("{}{}") {
        bare.truncate(bare.len() - 2);
    }
    match bare.as_str() {
        "{}" | "DISTINCT{}" | "{}OVER{}" => Shape::Same,
        "WHEN{}THEN{}" => Shape::When,
        "{}={}"
        | "{}!={}"
        | "{}<>{}"
        | "{}<{}"
        | "{}<={}"
        | "{}>{}"
        | "{}>={}"
        | "{}<=>{}"
        | "NOT{}<=>{}"
        | "{}IN{}"
        | "{}NOTIN{}"
        | "{}BETWEEN{}AND{}"
        | "{}NOTBETWEEN{}AND{}" => Shape::Compare,
        "MIN{}" | "MAX{}" | "COALESCE{}" | "IFNULL{}" | "NULLIF{}" | "GREATEST{}" | "LEAST{}" => {
            Shape::Pick
        }
        "CASE{}END" | "CASE{}ELSE{}END" => Shape::Case,
        "IF{}" | "CASEWHEN{}THEN{}END" | "CASEWHEN{}THEN{}ELSE{}END" => Shape::If,
        "{}+{}" | "{}-{}" => Shape::Add,
        "{}*{}" => Shape::Multiply,
        "{}/{}" => Shape::Divide,
        "SUM{}" | "AVG{}" | "ROUND{}" | "SUMDISTINCT{}" | "AVGDISTINCT{}" => Shape::Sum,
        "COUNT{}" | "COUNTDISTINCT{}" | "EXISTS{}" | "{}ISNULL" | "{}ISNOTNULL" => Shape::Counted,
        "ORDERBY{}" | "GROUPBY{}" | "PARTITIONBY{}" | "{}DESC" => Shape::Order,
        "NOT{}" => Shape::Logic,
        _ if bare.starts_with("{}LIKE{}") || bare.starts_with("{}NOTLIKE{}") => Shape::Match,
        _ if [" WHERE {}", " HAVING {}", " ON {}"]
            .iter()
            .any(|clause| template.ends_with(clause)) =>
        {
            Shape::Condition
        }
        _ if ["AND", "OR", "XOR"]
            .iter()
            .any(|word| bare.contains("{}") && bare.split(word).all(|side| side == "{}")) =>
        {
            Shape::Logic
        }
        _ => Shape::Other,
    }
}

/// Whether `template` compares one parameter with a name or a string, as
/// `len > {}` does.
fn compares_text(template: &str) -> bool {
    let is_text = |word: &str| {
        let string = word.strip_prefix('\'').and_then(|w| w.strip_suffix('\''));
        string.is_some_and(|s| !s.contains('\''))
            || word.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '`'))
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '`' | '.'))
    };
    let template = template.trim();
    let first = template
        .split_once(' ')
        .filter(|(word, _)| is_text(word))
        .map(|(_, rest)| format!("{{}} {rest}"));
    let last = template
        .rsplit_once(' ')
        .filter(|(_, word)| is_text(word))
        .map(|(rest, _)| format!("{rest} {{}}"));
    [first, last]
        .into_iter()
        .flatten()
        .any(|template| operator(&template) == Shape::Compare)
}

/// The shape of one function call over parameters and strings, by what the
/// function does with a `TIME`.
fn called(template: &str) -> Shape {
    let call = || {
        let (name, rest) = template.trim().split_once('(')?;
        let arguments = rest.strip_suffix(')')?;
        let unquoted: String = arguments.split('\'').step_by(2).collect();
        let unquoted = unquoted.replace("DISTINCT ", "").replace("SEPARATOR", "");
        let only_parameters = unquoted
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '{' | '}' | ','));
        (only_parameters && !arguments.contains('\\')).then(|| name.to_ascii_uppercase())
    };
    match call().as_deref() {
        Some("TIME_FORMAT" | "CONCAT" | "CONCAT_WS" | "GROUP_CONCAT") => Shape::OfTime,
        Some("TIME_TO_SEC" | "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND") => Shape::NumberOfTime,
        Some("ADDTIME" | "SUBTIME") => Shape::Shift,
        _ if template.eq_ignore_ascii_case("CAST({} AS CHAR)") => Shape::OfTime,
        _ => Shape::Other,
    }
}

/// The values a node of `shape` works on.
fn operands(shape: Shape, params: &[Param]) -> Vec<&Param> {
    match shape {
        // The first field; the other clauses aren't its value.
        Shape::Select => values(params.get(1..2).unwrap_or_default())
            .into_iter()
            .take(1)
            .collect(),
        Shape::When | Shape::If => values(params).into_iter().skip(1).collect(),
        Shape::Condition => values(params.last().map(std::slice::from_ref).unwrap_or_default()),
        _ => values(params),
    }
}

pub(crate) fn unit(expr: &Expr) -> Unit {
    let shape = shape(&expr.template);
    match shape {
        Shape::Total => return Unit::Total,
        Shape::Length => return Unit::Length,
        Shape::Micros
        | Shape::Compare
        | Shape::CompareText
        | Shape::Counted
        | Shape::OfTime
        | Shape::NumberOfTime
        | Shape::Logic
        | Shape::Order
        | Shape::Match => return Unit::Plain,
        // Raw text around what it reads: a sub-select's field, maybe.
        Shape::Condition => {
            let read = expr
                .parameters
                .split_last()
                .map_or(&[][..], |(_, read)| read);
            let plain = read.iter().all(|param| unit_of(param) == Unit::Plain);
            return if plain { Unit::Plain } else { Unit::Unknown };
        }
        _ => {}
    }
    let units: Vec<Unit> = operands(shape, &expr.parameters)
        .into_iter()
        .map(unit_of)
        .collect();
    let has = |wanted: Unit| units.contains(&wanted);
    let first = units.first().copied().unwrap_or(Unit::Plain);
    match shape {
        Shape::Select | Shape::Same | Shape::When | Shape::Shift => first,
        Shape::Sum if first == Unit::Length => Unit::Total,
        Shape::Sum => first,
        _ if has(Unit::Unknown) => Unit::Unknown,
        _ if !has(Unit::Total) && !has(Unit::Length) => Unit::Plain,
        Shape::Pick | Shape::Case | Shape::If if has(Unit::Total) => Unit::Total,
        Shape::Pick | Shape::Case | Shape::If => Unit::Length,
        // A ratio of two durations is a number.
        Shape::Divide if !has(Unit::Plain) => Unit::Plain,
        Shape::Add | Shape::Multiply | Shape::Divide => Unit::Total,
        _ => Unit::Unknown,
    }
}

fn unit_of(param: &Param) -> Unit {
    match param {
        ExpressiveEnum::Nested(expr) => unit(expr),
        ExpressiveEnum::Scalar(value) if is_length(value) => Unit::Length,
        _ => Unit::Plain,
    }
}

/// The values `params` hold, with brackets and lists taken apart.
fn values(params: &[Param]) -> Vec<&Param> {
    let mut found = Vec::new();
    for param in params {
        match param {
            ExpressiveEnum::Nested(expr) if is_wrapper(expr) => {
                found.extend(values(&expr.parameters));
            }
            other => found.push(other),
        }
    }
    found
}

/// Whether `expr` is only brackets or a list.
fn is_wrapper(expr: &Expr) -> bool {
    !expr.parameters.is_empty()
        && expr
            .template
            .replace("{}", "")
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '(' | ')' | ','))
}

/// `change` made to each of [`values`].
fn change_values(
    params: Vec<Param>,
    change: &mut dyn FnMut(Param) -> Result<Param>,
) -> Result<Vec<Param>> {
    params
        .into_iter()
        .map(|param| match param {
            ExpressiveEnum::Nested(mut expr) if is_wrapper(&expr) => {
                expr.parameters = change_values(expr.parameters, change)?;
                Ok(ExpressiveEnum::Nested(expr))
            }
            other => change(other),
        })
        .collect()
}

/// `change` made to each of [`operands`], in a `CASE` to what its branches
/// give.
fn change_operands(
    shape: Shape,
    params: Vec<Param>,
    change: &mut dyn FnMut(Param) -> Result<Param>,
) -> Result<Vec<Param>> {
    let mut is_condition = matches!(shape, Shape::When | Shape::If);
    change_values(params, &mut |value| match value {
        condition if std::mem::take(&mut is_condition) => Ok(condition),
        ExpressiveEnum::Nested(mut branch)
            if shape == Shape::Case && self::shape(&branch.template) == Shape::When =>
        {
            branch.parameters = change_operands(Shape::When, branch.parameters, change)?;
            Ok(ExpressiveEnum::Nested(branch))
        }
        value => change(value),
    })
}

/// `expr` with every duration in the unit it is compared or totalled in. An
/// error names the operation that mixes a duration with something else.
pub(crate) fn settle(mut expr: Expr) -> Result<Expr> {
    let template = expr.template.clone();
    let shape = shape(&template);
    let held = operands(shape, &expr.parameters);
    let units: Vec<Unit> = held.iter().map(|value| unit_of(value)).collect();
    let has = |wanted: Unit| units.contains(&wanted);
    let has_duration = has(Unit::Length) || has(Unit::Total);
    let first = units.first().copied().unwrap_or(Unit::Plain);

    let passes_on = matches!(
        shape,
        Shape::Total
            | Shape::Length
            | Shape::Select
            | Shape::Same
            | Shape::When
            | Shape::Counted
            | Shape::Other
    );
    if !passes_on && has(Unit::Unknown) {
        let at = units.iter().position(|unit| *unit == Unit::Unknown);
        let lost = at.map_or(template.as_str(), |at| origin(held[at], &template));
        let words = lost.to_ascii_uppercase();
        let joins = words.starts_with("NOT ") || words.contains(" AND ") || words.contains(" OR ");
        if joins && lost.contains(['<', '>', '=']) {
            return Err(refused(
                lost,
                "write one comparison each, joined with `.and_()`",
            ));
        }
        return Err(refused(lost, INSTEAD));
    }
    // A `TIME` picked beside an expression that isn't one comes back as text.
    let as_text = template.trim().to_ascii_uppercase().starts_with("NULLIF")
        || held.iter().zip(&units).any(|(value, unit)| match value {
            ExpressiveEnum::Nested(e) => *unit == Unit::Plain && !is_nothing(e),
            _ => false,
        });

    match shape {
        Shape::Length => expr.template = "{}".to_string(),
        Shape::CompareText | Shape::Condition | Shape::Logic if has(Unit::Total) => {
            return Err(refused(&template, AS_PARAMETER));
        }
        Shape::CompareText
            if has_duration && template.split('\'').nth(1).is_some_and(not_clock) =>
        {
            return Err(refused(&template, AS_PARAMETER));
        }
        Shape::Shift if first == Unit::Length => {
            return Err(refused(
                &template,
                "it cuts what is longer than a `TIME`; use sql::add or sql::sub",
            ));
        }
        Shape::OfTime | Shape::NumberOfTime | Shape::Shift | Shape::Match if has(Unit::Total) => {
            return Err(refused(
                &template,
                "it reads a stored duration, and this is a total; divide the total by a duration \
                 for a number",
            ));
        }
        Shape::Compare | Shape::Pick | Shape::Case | Shape::If if has(Unit::Total) => {
            expr.parameters = change_operands(shape, expr.parameters, &mut |value| {
                in_micros(&template, value, DECLARE)
            })?;
        }
        Shape::Compare | Shape::Pick | Shape::Case | Shape::If if has_duration => {
            expr.parameters = change_operands(shape, expr.parameters, &mut |value| {
                as_time(&template, value)
            })?;
            if shape != Shape::Compare && as_text {
                expr.template = format!("CAST({template} AS TIME(6))");
            }
        }
        Shape::Add if has_duration => {
            expr.parameters = change_values(expr.parameters, &mut |value| {
                in_micros(
                    &template,
                    value,
                    "both sides have to be durations; to move a datetime use \
                     sql::fx(\"ADDTIME\", [datetime, duration])",
                )
            })?;
        }
        Shape::Multiply | Shape::Divide if has_duration => {
            let ratio = !has(Unit::Plain);
            let by_number = units.len() == 2
                && match shape {
                    Shape::Divide => units[1] == Unit::Plain || ratio,
                    _ => !ratio,
                };
            if !by_number {
                return Err(refused(
                    &template,
                    "multiply or divide a duration by a number, or divide it by a duration",
                ));
            }
            expr.parameters = change_values(expr.parameters, &mut |value| match unit_of(&value) {
                Unit::Plain => number(&template, value),
                _ => in_micros(&template, value, DECLARE),
            })?;
        }
        Shape::Sum if first != Unit::Plain => {
            let mut is_first = true;
            expr.parameters = change_values(expr.parameters, &mut |value| {
                if std::mem::take(&mut is_first) {
                    in_micros(&template, value, DECLARE)
                } else {
                    Ok(value)
                }
            })?;
        }
        Shape::Other if has(Unit::Length) && has(Unit::Total) => {
            return Err(refused(&template, INSTEAD));
        }
        _ => {}
    }

    expr.parameters = expr
        .parameters
        .into_iter()
        .map(|param| match param {
            ExpressiveEnum::Nested(inner) => settle(inner).map(ExpressiveEnum::Nested),
            other => Ok(other),
        })
        .collect::<Result<_>>()?;
    Ok(expr)
}

const DECLARE: &str = "every value in it has to be a duration; for a column use \
                       `table.column(…)` and declare it `duration`, and write a fixed one as a \
                       parameter, \"4h\"";

/// The template that loses the unit of `value`, which `outer` holds.
fn origin<'a>(value: &'a Param, outer: &'a str) -> &'a str {
    let ExpressiveEnum::Nested(expr) = value else {
        return outer;
    };
    operands(shape(&expr.template), &expr.parameters)
        .into_iter()
        .find(|inner| unit_of(inner) == Unit::Unknown)
        .map_or(&expr.template, |inner| origin(inner, &expr.template))
}

fn refused(template: &str, why: &str) -> VantageError {
    let operation = template.trim();
    error!(
        format!("MySQL can't tell the unit of a duration in `{operation}`: {why}"),
        operation = operation
    )
    .mark_invalid_value()
}

/// `value`, bound beside a duration, as one. Empty text is refused: as null it
/// would match no row, and every parent under `count() == 0`.
fn bound_length(template: &str, value: &AnyMysqlType) -> Result<Option<TimeDelta>> {
    let operation = template.trim();
    if value.value().as_text().is_some_and(str::is_empty) {
        return Err(error!(
            format!("the duration compared in `{operation}` is empty"),
            operation = operation
        )
        .mark_incorrect_usage());
    }
    let cell = duration_cell(operation, value.value()).map_err(VantageError::mark_invalid_value)?;
    Ok(as_duration(&cell))
}

/// `value` as microseconds, beside a total; `why` it can't be anything else.
fn in_micros(template: &str, value: Param, why: &str) -> Result<Param> {
    match (unit_of(&value), value) {
        (Unit::Total, value) => Ok(value),
        (Unit::Length | Unit::Plain, ExpressiveEnum::Scalar(value)) => {
            let micros = bound_length(template, &value)?.map(|length| {
                length
                    .num_microseconds()
                    .ok_or_else(|| refused(template, "the duration is out of range"))
            });
            Ok(ExpressiveEnum::Scalar(AnyMysqlType::new(
                micros.transpose()?,
            )))
        }
        (Unit::Length, ExpressiveEnum::Nested(expr)) => Ok(ExpressiveEnum::Nested(micros(expr))),
        (Unit::Plain, ExpressiveEnum::Nested(expr)) if is_nothing(&expr) => {
            Ok(ExpressiveEnum::Nested(expr))
        }
        _ => Err(refused(template, why)),
    }
}

/// `value` beside a `TIME`. A bound one is a duration too: MySQL would read
/// text and numbers by their digits. An expression may well be a `TIME`, if
/// it isn't a number.
fn as_time(template: &str, value: Param) -> Result<Param> {
    match value {
        ExpressiveEnum::Scalar(value) if !is_length(&value) => {
            let length = bound_length(template, &value)?;
            Ok(ExpressiveEnum::Scalar(AnyMysqlType::new(length)))
        }
        ExpressiveEnum::Nested(expr) if unit(&expr) == Unit::Plain && is_number(&expr) => {
            Err(refused(template, NUMBER))
        }
        ExpressiveEnum::Nested(expr)
            if expr.parameters.is_empty()
                && expr
                    .template
                    .trim()
                    .strip_prefix('\'')
                    .is_some_and(|text| not_clock(text.strip_suffix('\'').unwrap_or(text))) =>
        {
            Err(refused(template, AS_PARAMETER))
        }
        other => Ok(other),
    }
}

/// Whether `expr`, which is no duration, can only be a number.
fn is_number(expr: &Expr) -> bool {
    let shape = shape(&expr.template);
    match shape {
        Shape::Counted
        | Shape::NumberOfTime
        | Shape::Sum
        | Shape::Add
        | Shape::Multiply
        | Shape::Divide => true,
        Shape::Select | Shape::Same | Shape::When | Shape::Pick | Shape::Case | Shape::If => {
            operands(shape, &expr.parameters)
                .into_iter()
                .any(|value| matches!(value, ExpressiveEnum::Nested(e) if is_number(e)))
        }
        _ if !expr.parameters.is_empty() => false,
        _ => {
            let text = expr.template.trim();
            text.to_ascii_uppercase().starts_with("COUNT(")
                || text.parse::<f64>().is_ok() && !is_nothing(expr)
        }
    }
}

/// Whether `text` isn't `[-]H:MM[:SS[.f]]` in the range of a `TIME`, which is
/// all MySQL reads as the length it says.
fn not_clock(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    let (clock, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let parts: Vec<&str> = clock.split(':').collect();
    let [hours, sixtieths @ ..] = parts.as_slice() else {
        return true;
    };
    let has_parts = match sixtieths.len() {
        1 => !text.contains('.'),
        parts => parts == 2,
    };
    !(has_parts
        && digits(hours)
        && hours.parse::<u32>().is_ok_and(|hours| hours <= 838)
        && sixtieths
            .iter()
            .all(|part| part.len() == 2 && digits(part) && *part < "60")
        && digits(fraction))
}

/// `value` as what a duration is multiplied or divided by.
fn number(template: &str, value: Param) -> Result<Param> {
    match &value {
        ExpressiveEnum::Scalar(scalar) if matches!(scalar.value(), CborValue::Text(_)) => {
            Err(refused(template, "text isn't a number"))
        }
        _ => Ok(value),
    }
}

/// Whether `expr` is null or zero, which are the same in every unit.
fn is_nothing(expr: &Expr) -> bool {
    let template = expr.template.trim();
    expr.parameters.is_empty() && (template == "0" || template.eq_ignore_ascii_case("null"))
}
