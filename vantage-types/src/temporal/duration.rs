//! A duration is a fixed length of time, so nothing here knows a month or a year. All arithmetic
//! is on whole nanoseconds in `i128`, which holds every `TimeDelta` with room to spare.

use std::fmt::Write as _;

use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_core::{Result, error};

/// RFC 9581 duration: a map of `1: seconds` and, only when there is a fraction,
/// `-9: nanoseconds`. The fraction always adds, so -2.5 s is `{1: -3, -9: 500000000}`.
pub const TAG_DURATION: u64 = 1002;
/// Accepted on input only: SurrealDB's duration text.
pub(super) const TAG_SURREAL_DURATION_TEXT: u64 = 13;
/// Accepted on input only: SurrealDB's `[seconds, nanos]`, trailing zeros left out.
pub(crate) const TAG_SURREAL_DURATION: u64 = 14;

const KEY_SECONDS: i128 = 1;
const KEY_MILLIS: i128 = -3;
const KEY_MICROS: i128 = -6;
const KEY_NANOS: i128 = -9;

const MICRO: i128 = 1_000;
const MILLI: i128 = 1_000 * MICRO;
const SECOND: i128 = 1_000 * MILLI;
const MINUTE: i128 = 60 * SECOND;
const HOUR: i128 = 60 * MINUTE;
const DAY: i128 = 24 * HOUR;
const WEEK: i128 = 7 * DAY;

type Unit = (&'static str, i128);

/// SurrealDB writes 365 days as `1y`. Anywhere else a year is refused.
const SURREAL_UNITS: &[Unit] = &[
    ("y", 365 * DAY),
    ("w", WEEK),
    ("d", DAY),
    ("h", HOUR),
    ("m", MINUTE),
    ("s", SECOND),
    ("ms", MILLI),
    ("us", MICRO),
    // The micro sign and the Greek letter look the same and are different characters.
    ("\u{b5}s", MICRO),
    ("\u{3bc}s", MICRO),
    ("ns", 1),
];
const ISO_DATE_UNITS: &[Unit] = &[("W", WEEK), ("D", DAY)];
const ISO_TIME_UNITS: &[Unit] = &[("H", HOUR), ("M", MINUTE), ("S", SECOND)];
const WRITTEN_UNITS: &[Unit] = &[
    ("d", DAY),
    ("h", HOUR),
    ("m", MINUTE),
    ("s", SECOND),
    ("ms", MILLI),
    ("us", MICRO),
    ("ns", 1),
];

pub fn duration(d: &TimeDelta) -> CborValue {
    let nanos = to_nanos(d);
    let int = |n: i128| {
        CborValue::Integer(
            i64::try_from(n)
                .expect("a TimeDelta's seconds fit i64")
                .into(),
        )
    };
    let mut entries = vec![(int(KEY_SECONDS), int(nanos.div_euclid(SECOND)))];
    let fraction = nanos.rem_euclid(SECOND);
    if fraction != 0 {
        entries.push((int(KEY_NANOS), int(fraction)));
    }
    CborValue::Tag(TAG_DURATION, Box::new(CborValue::Map(entries)))
}

/// A duration from any accepted carrier form, or text. A bare number isn't one: nothing says what
/// it counts.
pub fn as_duration(value: &CborValue) -> Option<TimeDelta> {
    match value {
        CborValue::Tag(TAG_DURATION, inner) => from_map(inner),
        CborValue::Tag(TAG_SURREAL_DURATION_TEXT, inner) => match &**inner {
            CborValue::Text(s) => read(s, SURREAL_UNITS).ok(),
            _ => None,
        },
        CborValue::Tag(TAG_SURREAL_DURATION, inner) => from_pair(inner),
        CborValue::Text(s) => parse_duration(s).ok(),
        _ => None,
    }
}

/// A cell or operand of the duration column `column` as [`duration`] writes it, read by
/// [`as_duration`]. Null for null and for empty text, which is how a form clears a field. An
/// untagged `[seconds, nanos]` or `{secs, nanos}` also counts, because that is how serde writes a
/// struct's `TimeDelta` or `std::time::Duration` field; a store that keeps some other pair in a
/// duration column isn't noticed.
/// The error names the column and the value and says why; mark it `mark_invalid_value` when the
/// value was given rather than stored.
pub fn duration_cell(column: &str, value: &CborValue) -> Result<CborValue> {
    let text = match value {
        CborValue::Null => return Ok(CborValue::Null),
        CborValue::Text(s) if s.is_empty() => return Ok(CborValue::Null),
        CborValue::Text(s) => Some(s.clone()),
        CborValue::Integer(n) => Some(i128::from(*n).to_string()),
        CborValue::Float(f) => Some(f.to_string()),
        CborValue::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    let length = match value {
        CborValue::Array(parts) if parts.len() == 2 => from_pair(value),
        CborValue::Map(entries) => from_std(entries),
        _ => as_duration(value),
    };
    if let Some(length) = length {
        return Ok(duration(&length));
    }
    let reason = match text.map(|s| parse_duration(&s)) {
        Some(Err(e)) => e.message().to_string(),
        _ => format!("`{}` isn't a duration", cut(&format!("{value:?}"), 80)),
    };
    Err(error!(format!("`{column}`: {reason}")))
}

/// Compact text (`2h45m`, `1.5h`), ISO 8601 (`PT2H45M`) or clock text with all three parts
/// (`02:45:00`), each with an optional leading sign. The parts of ISO text may have their own,
/// `PT-2H-45M`, as Java and Postgres write it. The error says what is wrong and what to write
/// instead.
pub fn parse_duration(s: &str) -> Result<TimeDelta> {
    read(s, &SURREAL_UNITS[1..]).map_err(|reason| {
        let input = cut(s, 80);
        error!(format!("`{input}` isn't a duration: {reason}")).mark_invalid_value()
    })
}

/// For people: days and smaller, `1d2h`, `1s500ms`, `-5m`, `0s`.
pub fn format_duration(d: &TimeDelta) -> String {
    let nanos = to_nanos(d);
    if nanos == 0 {
        return "0s".to_string();
    }
    let mut out = sign(nanos);
    let mut rest = nanos.abs();
    for (unit, size) in WRITTEN_UNITS {
        push_count(&mut out, rest / size, unit);
        rest %= size;
    }
    out
}

/// For JSON: ISO 8601 that stops at hours, `PT26H`, because several readers take an ISO day as a
/// calendar day.
pub fn format_duration_iso(d: &TimeDelta) -> String {
    let nanos = to_nanos(d);
    if nanos == 0 {
        return "PT0S".to_string();
    }
    let mut out = sign(nanos);
    out.push_str("PT");
    let rest = nanos.abs();
    push_count(&mut out, rest / HOUR, "H");
    push_count(&mut out, rest % HOUR / MINUTE, "M");
    let (seconds, fraction) = (rest % MINUTE / SECOND, rest % SECOND);
    if fraction == 0 {
        push_count(&mut out, seconds, "S");
    } else {
        let digits = format!("{fraction:09}");
        let _ = write!(out, "{seconds}.{}S", digits.trim_end_matches('0'));
    }
    out
}

fn sign(nanos: i128) -> String {
    if nanos < 0 { "-" } else { "" }.to_string()
}

fn push_count(out: &mut String, count: i128, unit: &str) {
    if count != 0 {
        let _ = write!(out, "{count}{unit}");
    }
}

fn to_nanos(d: &TimeDelta) -> i128 {
    i128::from(d.num_seconds()) * SECOND + i128::from(d.subsec_nanos())
}

fn from_nanos(nanos: i128) -> Option<TimeDelta> {
    let seconds = i64::try_from(nanos.div_euclid(SECOND)).ok()?;
    let fraction = u32::try_from(nanos.rem_euclid(SECOND)).ok()?;
    TimeDelta::new(seconds, fraction)
}

/// The payload of tag 1002. Strict, because a guess here changes a value silently: a key it
/// doesn't know, a repeated key, two fractions or a fraction of a second or more is no duration.
fn from_map(inner: &CborValue) -> Option<TimeDelta> {
    let CborValue::Map(entries) = inner else {
        return None;
    };
    let mut seconds = None;
    let mut fraction = None;
    for (key, value) in entries {
        let value = integer(value)?;
        let (slot, value) = match integer(key)? {
            KEY_SECONDS => (&mut seconds, value),
            KEY_MILLIS => (&mut fraction, value.checked_mul(MILLI)?),
            KEY_MICROS => (&mut fraction, value.checked_mul(MICRO)?),
            KEY_NANOS => (&mut fraction, value),
            _ => return None,
        };
        if slot.replace(value).is_some() {
            return None;
        }
    }
    from_parts(seconds?, fraction.unwrap_or(0))
}

/// `[seconds, nanos]`, the nanoseconds always adding.
fn from_pair(inner: &CborValue) -> Option<TimeDelta> {
    let CborValue::Array(parts) = inner else {
        return None;
    };
    let (seconds, nanos) = match parts.as_slice() {
        [] => (0, 0),
        [seconds] => (integer(seconds)?, 0),
        [seconds, nanos] => (integer(seconds)?, integer(nanos)?),
        _ => return None,
    };
    from_parts(seconds, nanos)
}

/// `{secs, nanos}` in either order and nothing else, as serde writes a `std::time::Duration`,
/// which is never negative.
fn from_std(entries: &[(CborValue, CborValue)]) -> Option<TimeDelta> {
    let [(CborValue::Text(a), x), (CborValue::Text(b), y)] = entries else {
        return None;
    };
    let (seconds, nanos) = match (a.as_str(), b.as_str()) {
        ("secs", "nanos") => (integer(x)?, integer(y)?),
        ("nanos", "secs") => (integer(y)?, integer(x)?),
        _ => return None,
    };
    (seconds >= 0).then(|| from_parts(seconds, nanos))?
}

fn from_parts(seconds: i128, nanos: i128) -> Option<TimeDelta> {
    if !(0..SECOND).contains(&nanos) {
        return None;
    }
    from_nanos(seconds.checked_mul(SECOND)?.checked_add(nanos)?)
}

fn integer(value: &CborValue) -> Option<i128> {
    match value {
        CborValue::Integer(i) => Some(i128::from(*i)),
        _ => None,
    }
}

type Read<T> = std::result::Result<T, String>;

/// How one run of `<number><unit>` is written.
struct Counts<'a> {
    units: &'a [Unit],
    /// Two units to propose for a number without one.
    propose: [&'static str; 2],
    /// Whether each number may have its own sign.
    signed: bool,
    /// The reason for refusing a unit that isn't in `units`.
    unknown: fn(&str) -> String,
}

const ISO_DATE: Counts = Counts {
    units: ISO_DATE_UNITS,
    propose: ["W", "D"],
    signed: true,
    unknown: unknown_iso_date_unit,
};
const ISO_TIME: Counts = Counts {
    units: ISO_TIME_UNITS,
    propose: ["M", "S"],
    signed: true,
    unknown: unknown_iso_time_unit,
};

/// `units` are the compact ones to accept; the error is the reason alone.
fn read(s: &str, units: &[Unit]) -> Read<TimeDelta> {
    let text = s.trim();
    if text.is_empty() {
        return Err("the text is empty; write one like `2h45m`".to_string());
    }
    let (minus, length) = split_sign(text);
    let nanos = if let Some(iso) = length.strip_prefix('P') {
        read_iso(iso, minus)?
    } else if length.contains(':') {
        read_clock(length, minus)?
    } else {
        let compact = Counts {
            units,
            propose: ["m", "s"],
            signed: false,
            unknown: unknown_compact_unit,
        };
        read_counts(length, minus, &compact)?
    };
    negate_if(minus, nanos)
        .and_then(from_nanos)
        .ok_or_else(too_long)
}

/// `"-"` or `""`, ready to repeat in a proposal, and what follows the sign.
fn split_sign(text: &str) -> (&'static str, &str) {
    if let Some(rest) = text.strip_prefix('-') {
        ("-", rest)
    } else {
        ("", text.strip_prefix('+').unwrap_or(text))
    }
}

fn negate_if(minus: &str, nanos: i128) -> Option<i128> {
    if minus.is_empty() {
        Some(nanos)
    } else {
        nanos.checked_neg()
    }
}

/// At most `most` characters of the input, for an error message.
fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// A piece of the input inside a reason, which follows a longer quote of the whole.
fn piece(text: &str) -> String {
    cut(text, 20)
}

/// What follows the `P`. `minus` is the sign already read, for the proposal.
fn read_iso(text: &str, minus: &str) -> Read<i128> {
    if text.contains(char::is_whitespace) {
        return Err("ISO text has no spaces; write it like `PT2H45M`".to_string());
    }
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    if time.unwrap_or(date).is_empty() {
        let last = if time.is_some() { 'T' } else { 'P' };
        return Err(format!(
            "there is nothing after `{last}`; write it like `PT2H45M`"
        ));
    }
    let mut nanos = 0;
    if !date.is_empty() {
        nanos = read_counts(date, &format!("{minus}P"), &ISO_DATE)?;
    }
    if let Some(time) = time {
        let time = read_counts(time, &format!("{minus}P{date}T"), &ISO_TIME)?;
        nanos = nanos.checked_add(time).ok_or_else(too_long)?;
    }
    Ok(nanos)
}

/// `H…:MM:SS` with an optional fraction. `minus` is the sign already read, for the proposal.
fn read_clock(text: &str, minus: &str) -> Read<i128> {
    let parts: Vec<&str> = text.split(':').collect();
    let [hours, minutes, seconds] = parts[..] else {
        return Err(match parts[..] {
            [a, b] if is_digits(a) && is_digits(b) => {
                let (a, b) = (piece(a), piece(b));
                format!(
                    "it could be minutes or hours; write `{minus}{a}h{b}m` or `{minus}{a}m{b}s`, or all three parts, like `02:45:00`"
                )
            }
            _ => "clock text has three parts, all digits, like `02:45:00`".to_string(),
        });
    };
    if !is_digits(hours) {
        return Err("the hours aren't a whole number; write it like `02:45:00`".to_string());
    }
    if !is_sixtieth(minutes) {
        return Err("the minutes go from `00` to `59`, in two digits".to_string());
    }
    let whole_seconds = seconds.split_once('.').map_or(seconds, |(whole, _)| whole);
    let (_, after) = split_number(seconds)?;
    if !is_sixtieth(whole_seconds) || !after.is_empty() {
        return Err(
            "the seconds go from `00` to `59`, in two digits, like `02:45:00.5`".to_string(),
        );
    }
    [(hours, HOUR), (minutes, MINUTE), (seconds, SECOND)]
        .into_iter()
        .try_fold(0i128, |total, (number, size)| {
            total.checked_add(exact(number, size)?).ok_or_else(too_long)
        })
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_sixtieth(text: &str) -> bool {
    matches!(text.as_bytes(), [b'0'..=b'5', b'0'..=b'9'])
}

/// One or more `<number><unit>`, spaces allowed around both. `lead` is what was read before
/// `text`, for the proposal.
fn read_counts(text: &str, lead: &str, counts: &Counts) -> Read<i128> {
    let mut total = 0i128;
    let mut previous = i128::MAX;
    let mut minus = "";
    let mut rest = text;
    loop {
        if counts.signed {
            (minus, rest) = split_sign(rest);
        }
        let (number, after) = split_number(rest)?;
        let read = &text[..text.len() - after.len()];
        let after = after.trim_start();
        let unit_end = after
            .find(|c: char| {
                c.is_ascii_digit() || matches!(c, '.' | ',' | '+' | '-') || c.is_whitespace()
            })
            .unwrap_or(after.len());
        let (unit, next) = after.split_at(unit_end);
        if unit.is_empty() {
            // An ISO part means nothing without its `P`, so ISO text is proposed whole. A compact
            // number stands alone, and only the first one has the leading sign.
            let number = if counts.signed || read == number {
                piece(&format!("{lead}{read}"))
            } else {
                piece(number)
            };
            let [a, b] = counts.propose;
            return Err(format!(
                "the unit is missing; try `{number}{a}` or `{number}{b}`"
            ));
        }
        let Some((_, size)) = counts.units.iter().find(|(name, _)| *name == unit) else {
            return Err((counts.unknown)(unit));
        };
        // `5m5m` or `45m2h` is more likely a typing mistake than a sum.
        if *size >= previous {
            return Err("write each unit once, largest first, like `2h45m`".to_string());
        }
        previous = *size;
        let amount = negate_if(minus, exact(number, *size)?).ok_or_else(too_long)?;
        total = total.checked_add(amount).ok_or_else(too_long)?;
        rest = next.trim_start();
        if rest.is_empty() {
            return Ok(total);
        }
    }
}

/// The leading `<digits>[.<digits>]` and what follows it.
fn split_number(text: &str) -> Read<(&str, &str)> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(text);
    let mut end = whole;
    let mut complete = whole > 0;
    if let Some(fraction) = text[whole..].strip_prefix('.') {
        let fraction = digits(fraction);
        complete &= fraction > 0;
        end += 1 + fraction;
    }
    // `1,500s` could be a second and a half or 1500 seconds.
    if text[end..].starts_with(',') {
        return Err("a comma is ambiguous; use a point for decimals, like `1.5h`".to_string());
    }
    if !complete {
        let place = if text.is_empty() {
            "the end".to_string()
        } else {
            format!("`{}`", piece(text))
        };
        return Err(format!(
            "a number is expected at {place}; write it like `2h45m` or `0.5h`"
        ));
    }
    Ok(text.split_at(end))
}

/// `number` (from [`split_number`]) times `size` nanoseconds, or an error where that isn't a
/// whole nanosecond.
fn exact(number: &str, size: i128) -> Read<i128> {
    /// `size` times this many digits stays far below `i128::MAX`, and no unit has a whole number
    /// of nanoseconds at more.
    const MOST_FRACTION_DIGITS: usize = 18;

    let finer = || "it's finer than a nanosecond; use fewer digits after the point".to_string();
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let whole = whole
        .parse::<i128>()
        .ok()
        .and_then(|n| n.checked_mul(size))
        .ok_or_else(too_long)?;
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        return Ok(whole);
    }
    if fraction.len() > MOST_FRACTION_DIGITS {
        return Err(finer());
    }
    let scale = 10i128.pow(fraction.len() as u32);
    let scaled = fraction.parse::<i128>().map_err(|_| finer())? * size;
    if scaled % scale != 0 {
        return Err(finer());
    }
    whole.checked_add(scaled / scale).ok_or_else(too_long)
}

fn too_long() -> String {
    "it's too long; the most is about 292 million years".to_string()
}

fn unknown_compact_unit(unit: &str) -> String {
    let right = match unit.to_lowercase().as_str() {
        "y" | "yr" | "yrs" | "year" | "years" => return calendar_unit("a year", "`365d`"),
        "mo" | "mon" | "mons" | "month" | "months" => return calendar_unit("a month", "`30d`"),
        "wk" | "wks" | "week" | "weeks" => "w",
        "day" | "days" => "d",
        "hr" | "hrs" | "hour" | "hours" => "h",
        "min" | "mins" | "minute" | "minutes" => "m",
        "sec" | "secs" | "second" | "seconds" => "s",
        "msec" | "msecs" | "millisecond" | "milliseconds" => "ms",
        "usec" | "usecs" | "microsecond" | "microseconds" => "us",
        "nsec" | "nsecs" | "nanosecond" | "nanoseconds" => "ns",
        _ => {
            let unit = piece(unit);
            return format!("unknown unit `{unit}`; the units are `w d h m s ms us ns`");
        }
    };
    format!("unknown unit `{unit}`; write `{right}`")
}

fn unknown_iso_date_unit(unit: &str) -> String {
    match unit {
        "Y" => calendar_unit("a year", "`P365D`"),
        "M" => calendar_unit("a month", "`P30D`, or `PT1M` for a minute"),
        "H" | "S" => format!("`{unit}` goes after a `T`, like `PT2H45M`"),
        _ => format!(
            "unknown unit `{}`; before `T` the units are `W D`",
            piece(unit)
        ),
    }
}

fn unknown_iso_time_unit(unit: &str) -> String {
    match unit {
        "W" | "D" => format!("`{unit}` goes before `T`, like `P1DT2H`"),
        _ => format!(
            "unknown unit `{}`; after `T` the units are `H M S`",
            piece(unit)
        ),
    }
}

fn calendar_unit(name: &str, instead: &str) -> String {
    format!("{name} has no fixed length; write days, like {instead}")
}
