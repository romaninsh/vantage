//! Value conversions between the CBOR carrier and Rhai `Dynamic`.
//!
//! Shared by the conventional-reference code (which seeds the parent
//! `row` map and lowers condition scalars) and the fetch code (which
//! materialises fetched records). Public so the other data-layer crates
//! (diorama's servo, the faker effects) round-trip values the same way — one
//! converter, so a record id renders as `"table:id"` in every script.
//!
//! JSON goes through `vantage_rhai::{to_json, from_json}`.

use ciborium::Value as CborValue;
use vantage_rhai::Ip;
use vantage_rhai::rhai::{Array, Blob, Dynamic, Engine, EvalAltResult, Map as RhaiMap, Token};
use vantage_types::{Record, temporal};

use crate::FilterOp;

/// `null()` in a script: an explicit NULL. `()` is a missing value (an unset
/// `session.uid`, a JSON `null`) and a condition refuses it; `null()` asks
/// for NULL. Both store NULL on a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Null;

/// Let a script parse `null`: Rhai reserves it as a keyword, so the engine's
/// token mapper reads it as a name. Syntax checks that compile a script
/// without registering `null()` call this alone.
pub fn null_token_hook(engine: &mut Engine) {
    #[allow(deprecated)]
    engine.on_parse_token(|token, _, _| match token {
        Token::Reserved(name) if name.as_str() == "null" => Token::Identifier(name),
        token => token,
    });
}

/// Register `null()` and its type `Null`.
pub fn register_null(engine: &mut Engine) {
    null_token_hook(engine);
    engine.register_type_with_name::<Null>("Null");
    engine.register_fn("null", || Null);
}

/// Convert a Rhai value into the universal CBOR carrier. Scalars, arrays and
/// maps pass through (an array is what an `in` condition takes); a value with
/// no CBOR story — a closure, a custom type — is an error naming the type.
///
/// An instant (a host's `now()`) travels as the standard CBOR datetime — tag
/// 0 over RFC 3339 text — which every driver with a datetime type reads as
/// one. A `Duration` travels as `Tag(1002)`.
pub fn dynamic_to_cbor(d: Dynamic) -> Result<CborValue, Box<EvalAltResult>> {
    if let Some(dt) = d.clone().try_cast::<chrono::DateTime<chrono::Utc>>() {
        return Ok(CborValue::Tag(
            0,
            Box::new(CborValue::Text(dt.to_rfc3339())),
        ));
    }
    if let Some(length) = d.clone().try_cast::<chrono::TimeDelta>() {
        return Ok(temporal::duration(&length));
    }
    if let Some(ip) = d.clone().try_cast::<Ip>() {
        return Ok(CborValue::Text(ip.to_string()));
    }
    if d.is_unit() || d.is::<Null>() {
        Ok(CborValue::Null)
    } else if d.is::<bool>() {
        Ok(CborValue::Bool(d.cast::<bool>()))
    } else if d.is::<i64>() {
        Ok(CborValue::Integer(d.cast::<i64>().into()))
    } else if d.is::<f64>() {
        Ok(CborValue::Float(d.cast::<f64>()))
    } else if d.is::<String>() {
        Ok(CborValue::Text(d.cast::<String>()))
    } else if d.is::<char>() {
        Ok(CborValue::Text(d.cast::<char>().to_string()))
    } else if d.is::<Blob>() {
        Ok(CborValue::Bytes(d.cast::<Blob>()))
    } else if d.is::<Array>() {
        let items = d
            .cast::<Array>()
            .into_iter()
            .map(dynamic_to_cbor)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CborValue::Array(items))
    } else if d.is::<RhaiMap>() {
        let pairs = d
            .cast::<RhaiMap>()
            .into_iter()
            .map(|(k, v)| Ok((CborValue::Text(k.to_string()), dynamic_to_cbor(v)?)))
            .collect::<Result<Vec<_>, Box<EvalAltResult>>>()?;
        Ok(CborValue::Map(pairs))
    } else if is_query_expression(&d) {
        Err(QUERY_EXPRESSION.into())
    } else {
        Err(format!(
            "no CBOR representation for rhai value of type '{}'",
            d.type_name()
        )
        .into())
    }
}

/// What a data verb says when it gets a query expression where it needs a
/// value: a line copied from an `expr:` (or a `where_expr`) into a hook
/// builds an expression there, not a value.
const QUERY_EXPRESSION: &str =
    "this is a query expression (from `expr:` or `where(...)`), not a value";

/// Whether `d` is a driver's query expression, identifier or relation: the
/// SQL and SurrealDB vocabularies name them `RhaiExpr`, `RhaiIdent`,
/// `RhaiRelation` and `RhaiTable`.
fn is_query_expression(d: &Dynamic) -> bool {
    let name = d.type_name();
    ["RhaiExpr", "RhaiIdent", "RhaiRelation", "RhaiTable"]
        .iter()
        .any(|kind| name.contains(kind))
}

/// [`dynamic_to_cbor`] for argument `value` of data verb `method`: a query
/// expression is refused naming the verb.
pub fn value_arg(method: &str, d: Dynamic) -> Result<CborValue, Box<EvalAltResult>> {
    if is_query_expression(&d) {
        return Err(format!("`{method}` takes a value; {QUERY_EXPRESSION}").into());
    }
    dynamic_to_cbor(d)
}

/// The refusal of `()` as the value of `where(column, …)`.
fn empty_condition_value(column: &str) -> String {
    format!("where({column}): the value is empty (()); use null() to match NULL")
}

/// The refusal of `null()` with `eq` or `ne`, which SQL can't match.
fn null_needs_is(column: &str) -> String {
    format!(r#"where({column}): null() needs "is" or "is_not""#)
}

/// The value of `where(column, op, value)`. `()` is refused: matching a
/// missing value as NULL would widen a rule (`where("user_id", session.uid)`
/// with no `uid` would show every unowned row). `null()` can't be ordered.
/// A list is refused if it holds either.
pub fn condition_arg(
    column: &str,
    op: FilterOp,
    d: Dynamic,
) -> Result<CborValue, Box<EvalAltResult>> {
    refuse_empty(column, op, &d)?;
    value_arg("where", d)
}

fn refuse_empty(column: &str, op: FilterOp, d: &Dynamic) -> Result<(), Box<EvalAltResult>> {
    if let Some(items) = d.read_lock::<Array>() {
        let mut items = items.iter();
        return items.try_for_each(|item| refuse_empty(column, FilterOp::Eq, item));
    }
    if d.is_unit() {
        return Err(empty_condition_value(column).into());
    }
    if d.is::<Null>() {
        if op.is_ordering() {
            return Err(format!(
                r#"where({column}): null() can't be ordered; use "is" or "is_not""#
            )
            .into());
        }
        if matches!(op, FilterOp::Eq | FilterOp::Ne) {
            return Err(null_needs_is(column).into());
        }
    }
    Ok(())
}

/// CBOR → Rhai `Dynamic`. Tagged values render their presentation form
/// (record ids as `"table:id"`, datetimes/UUIDs/decimals as their text —
/// the same shapes the UI grid shows) instead of degrading to unit. A
/// duration is a `Duration`, because no duration text sorts by length.
pub fn cbor_to_dynamic(v: &CborValue) -> Dynamic {
    match v {
        CborValue::Null => Dynamic::UNIT,
        CborValue::Bool(b) => Dynamic::from_bool(*b),
        CborValue::Integer(i) => {
            let n: i128 = (*i).into();
            match i64::try_from(n) {
                Ok(v) => Dynamic::from_int(v),
                // Beyond i64 (rhai's only int): decimal string, not a
                // silent wrap-around.
                Err(_) => Dynamic::from(n.to_string()),
            }
        }
        CborValue::Float(f) => Dynamic::from_float(*f),
        CborValue::Text(s) => Dynamic::from(s.clone()),
        CborValue::Bytes(b) => Dynamic::from_blob(b.clone()),
        CborValue::Array(a) => {
            let arr: Array = a.iter().map(cbor_to_dynamic).collect();
            Dynamic::from_array(arr)
        }
        CborValue::Map(m) => {
            let mut map = RhaiMap::new();
            for (k, val) in m {
                if let CborValue::Text(key) = k {
                    map.insert(key.as_str().into(), cbor_to_dynamic(val));
                }
            }
            Dynamic::from_map(map)
        }
        CborValue::Tag(temporal::TAG_DURATION, payload) => match temporal::as_duration(v) {
            Some(length) => Dynamic::from(length),
            // This conversion can't fail, so the value says what it is: a
            // duration column refuses the text by name if it's written back.
            None => Dynamic::from(format!(
                "unreadable duration {}",
                vantage_types::cbor_to_json(
                    &vantage_types::PresentationDialect,
                    (**payload).clone()
                )
            )),
        },
        CborValue::Tag(..) => {
            // A driver's own duration, which a rule hook sees before the
            // vista converts it.
            if let Some(length) = temporal::as_duration(v) {
                return Dynamic::from(length);
            }
            // Normalise the tagged value to plain CBOR via its JSON
            // presentation, then convert that.
            let plain = vantage_types::json_to_cbor(vantage_types::cbor_to_json(
                &vantage_types::PresentationDialect,
                v.clone(),
            ));
            cbor_to_dynamic(&plain)
        }
        _ => Dynamic::UNIT,
    }
}

/// A whole record as a Rhai map (used to seed `row` and to materialise rows).
pub fn record_to_dynamic(rec: &Record<CborValue>) -> Dynamic {
    Dynamic::from_map(record_to_map(rec))
}

/// A whole record as a Rhai map.
pub fn record_to_map(rec: &Record<CborValue>) -> RhaiMap {
    let mut map = RhaiMap::new();
    for (k, v) in rec.iter() {
        map.insert(k.as_str().into(), cbor_to_dynamic(v));
    }
    map
}

/// A Rhai map back into a record (used to pass a parent row to `get_ref`).
pub fn map_to_record(map: RhaiMap) -> Result<Record<CborValue>, Box<EvalAltResult>> {
    let mut out: Vec<(String, CborValue)> = Vec::with_capacity(map.len());
    for (k, v) in map {
        out.push((k.to_string(), dynamic_to_cbor(v)?));
    }
    Ok(out.into_iter().collect())
}
