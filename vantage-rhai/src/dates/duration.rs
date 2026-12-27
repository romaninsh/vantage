//! `Duration`: a fixed length of time, so no months or years here (`add_months` and `add_years`
//! move a date by those).
//!
//! Arithmetic is on whole nanoseconds in `i128` and every result is checked, because chrono's own
//! operators panic past the largest duration.

use std::fmt::Debug;

use chrono::TimeDelta;
use rhai::{Dynamic, Engine, ImmutableString};
use vantage_types::temporal::{format_duration, parse_duration};

use super::{Fallible, Instant, parse, register_comparisons, register_joins};

const SECOND: i128 = 1_000_000_000;

const OUT_OF_RANGE: &str = "the result is out of range";
const NOT_FINITE: &str = "the number isn't finite";
const BY_ZERO: &str = "can't divide by zero";

/// Nanoseconds, or why there are none.
type Nanos = Result<i128, &'static str>;

/// What makes a `Duration`, and its arithmetic with a `DateTime`. The constructors stay out of
/// [`register_type`]: a typed `minutes(i64)` on every host would win over a faker sim's own.
pub(super) fn register(engine: &mut Engine) {
    register_type(engine);

    for (name, seconds) in [
        ("seconds", 1),
        ("minutes", 60),
        ("hours", 3_600),
        ("days", 86_400),
    ] {
        let unit = seconds * SECOND;
        engine.register_fn(name, move |n: i64| {
            checked(Ok(unit * i128::from(n)), || format!("{name}({n})"))
        });
        engine.register_fn(name, move |n: f64| {
            checked(times(unit, n), || format!("{name}({n:?})"))
        });
    }
    engine.register_fn("duration", from_value);

    engine.register_fn("+", |at: Instant, d: TimeDelta| -> Fallible<Instant> {
        at.checked_add_signed(d)
            .ok_or_else(|| format!("DateTime + Duration: {OUT_OF_RANGE}").into())
    });
    engine.register_fn("-", |at: Instant, d: TimeDelta| -> Fallible<Instant> {
        at.checked_sub_signed(d)
            .ok_or_else(|| format!("DateTime - Duration: {OUT_OF_RANGE}").into())
    });
    // Any two instants are close enough for a `TimeDelta`.
    engine.register_fn("-", |a: Instant, b: Instant| a.signed_duration_since(b));
}

/// The type itself, for every host: a duration column of a row reads as one whether or not the
/// host can make one.
pub(crate) fn register_type(engine: &mut Engine) {
    engine.register_type_with_name::<TimeDelta>("Duration");
    engine.register_fn("to_string", |d: &mut TimeDelta| format_duration(d));
    engine.register_fn("to_debug", |d: &mut TimeDelta| format_duration(d));
    engine.register_get("seconds", |d: &mut TimeDelta| d.num_seconds());

    engine.register_fn("+", |a: TimeDelta, b: TimeDelta| {
        checked(Ok(nanos(&a) + nanos(&b)), || "Duration + Duration".into())
    });
    engine.register_fn("-", |a: TimeDelta, b: TimeDelta| {
        checked(Ok(nanos(&a) - nanos(&b)), || "Duration - Duration".into())
    });
    engine.register_fn("-", |d: TimeDelta| {
        checked(Ok(-nanos(&d)), || "-Duration".into())
    });
    engine.register_fn("*", |d: TimeDelta, n: i64| {
        let product = nanos(&d).checked_mul(n.into()).ok_or(OUT_OF_RANGE);
        checked(product, || format!("Duration * {n}"))
    });
    engine.register_fn("*", |d: TimeDelta, n: f64| {
        checked(times(nanos(&d), n), || format!("Duration * {n:?}"))
    });
    engine.register_fn("/", |d: TimeDelta, n: i64| {
        checked(over_whole(nanos(&d), n.into()), || {
            format!("Duration / {n}")
        })
    });
    engine.register_fn("/", |d: TimeDelta, n: f64| {
        checked(over(nanos(&d), n), || format!("Duration / {n:?}"))
    });
    engine.register_fn("/", |a: TimeDelta, b: TimeDelta| -> Fallible<f64> {
        if b.is_zero() {
            return Err(format!("Duration / Duration: {BY_ZERO}").into());
        }
        Ok(nanos(&a) as f64 / nanos(&b) as f64)
    });

    register_comparisons(engine, |text| parse_duration(text).ok());
    refuse_order_with::<i64>(engine);
    refuse_order_with::<f64>(engine);
    register_joins(engine, format_duration, |text| {
        reads_as_duration(text).or_else(|| parse(text).map(|_| "date"))
    });
}

/// The function that makes `text` a `Duration`, where it reads as one.
pub(super) fn reads_as_duration(text: &str) -> Option<&'static str> {
    parse_duration(text).is_ok().then_some("duration")
}

/// Rhai answers `false` for a pair it has no operator for, which would hide the missing unit.
/// `==` and `!=` keep that answer, so `in` works over a mixed list.
fn refuse_order_with<N>(engine: &mut Engine)
where
    N: Debug + Clone + Send + Sync + 'static,
{
    fn unit_missing(number: &impl Debug) -> Fallible<bool> {
        Err(format!(
            "{number:?} of what? Compare with `seconds({number:?})`, or compare the duration's `.seconds`"
        )
        .into())
    }
    for op in ["<", "<=", ">", ">="] {
        engine.register_fn(op, |_: TimeDelta, n: N| unit_missing(&n));
        engine.register_fn(op, |n: N, _: TimeDelta| unit_missing(&n));
    }
}

fn from_value(value: Dynamic) -> Fallible<TimeDelta> {
    if let Some(d) = value.clone().try_cast::<TimeDelta>() {
        return Ok(d);
    }
    if let Some(text) = value.clone().try_cast::<ImmutableString>() {
        return parse_duration(&text).map_err(|e| format!("duration: {e}").into());
    }
    if value.is_int() || value.is_float() {
        return Err(format!(
            "duration({value}): {value} of what? Write `seconds({value})` or `minutes({value})`"
        )
        .into());
    }
    Err(format!(
        "duration: expected a Duration or text like `2h45m`, got {}",
        value.type_name()
    )
    .into())
}

fn nanos(d: &TimeDelta) -> i128 {
    i128::from(d.num_seconds()) * SECOND + i128::from(d.subsec_nanos())
}

fn checked(nanos: Nanos, operation: impl Fn() -> String) -> Fallible<TimeDelta> {
    nanos
        .and_then(|n| from_nanos(n).ok_or(OUT_OF_RANGE))
        .map_err(|reason| format!("{}: {reason}", operation()).into())
}

fn from_nanos(nanos: i128) -> Option<TimeDelta> {
    let seconds = i64::try_from(nanos.div_euclid(SECOND)).ok()?;
    let fraction = u32::try_from(nanos.rem_euclid(SECOND)).ok()?;
    TimeDelta::new(seconds, fraction)
}

/// The whole part multiplies exactly: an `f64` holds every nanosecond of only the first 104 days.
fn times(nanos: i128, n: f64) -> Nanos {
    if !n.is_finite() {
        return Err(NOT_FINITE);
    }
    // A float past `i128` saturates in the cast, and the product is then out of range.
    let fraction = (nanos as f64 * n.fract()).round() as i128;
    nanos
        .checked_mul(n.trunc() as i128)
        .and_then(|whole| whole.checked_add(fraction))
        .ok_or(OUT_OF_RANGE)
}

fn over(nanos: i128, n: f64) -> Nanos {
    if !n.is_finite() {
        return Err(NOT_FINITE);
    }
    if n.fract() == 0.0 {
        return over_whole(nanos, n as i128);
    }
    Ok((nanos as f64 / n).round() as i128)
}

/// Rounds to the nearest nanosecond, halves away from zero.
fn over_whole(nanos: i128, n: i128) -> Nanos {
    if n == 0 {
        return Err(BY_ZERO);
    }
    let rest = (nanos % n).unsigned_abs();
    let nearest = if rest >= n.unsigned_abs() - rest {
        nanos.signum() * n.signum()
    } else {
        0
    };
    Ok(nanos / n + nearest)
}
