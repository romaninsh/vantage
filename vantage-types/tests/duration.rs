use chrono::TimeDelta;
use ciborium::Value as CborValue;
use vantage_types::TerminalRender;
use vantage_types::temporal::{
    TAG_DURATION, as_date, as_duration, as_instant, as_time, duration, duration_cell,
    format_duration, format_duration_iso, parse_duration,
};

const HALF: u32 = 500_000_000;

/// `nanos` always adds: -2.5 s is `(-3, HALF)`.
fn delta(secs: i64, nanos: u32) -> TimeDelta {
    TimeDelta::new(secs, nanos).unwrap()
}

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn int(i: i128) -> CborValue {
    CborValue::Integer(i.try_into().unwrap())
}

fn tagged(tag: u64, inner: CborValue) -> CborValue {
    CborValue::Tag(tag, Box::new(inner))
}

fn array(parts: &[i128]) -> CborValue {
    CborValue::Array(parts.iter().copied().map(int).collect())
}

fn map(entries: &[(i128, i128)]) -> CborValue {
    let entries = entries.iter().map(|(k, v)| (int(*k), int(*v)));
    tagged(TAG_DURATION, CborValue::Map(entries.collect()))
}

/// An untagged map with text keys.
fn named(entries: &[(&str, i128)]) -> CborValue {
    CborValue::Map(entries.iter().map(|(k, v)| (text(k), int(*v))).collect())
}

#[test]
fn text_reads_as_a_duration() {
    for (input, secs, nanos) in [
        ("2h45m", 9900, 0),
        ("2h 45m", 9900, 0),
        (" 2h45m ", 9900, 0),
        ("PT2H45M", 9900, 0),
        ("02:45:00", 9900, 0),
        ("1w2d", 777_600, 0),
        ("1.5h", 5400, 0),
        ("0.1s", 0, 100_000_000),
        ("1.10s", 1, 100_000_000),
        ("0.00000001w", 0, 6_048_000),
        ("1ms2us3ns", 0, 1_002_003),
        ("1µs", 0, 1000),
        ("1μs", 0, 1000),
        ("0s", 0, 0),
        ("-0s", 0, 0),
        ("-5m", -300, 0),
        ("-2.5s", -3, HALF),
        ("P1DT2H", 93_600, 0),
        ("P2W", 1_209_600, 0),
        ("PT0.5S", 0, HALF),
        ("-PT2.5S", -3, HALF),
        ("45:30:00", 163_800, 0),
        ("02:45:00.5", 9900, HALF),
        ("-00:05:00", -300, 0),
        ("+5m", 300, 0),
        ("+PT5M", 300, 0),
        ("+02:45:00", 9900, 0),
        ("2 h", 7200, 0),
        ("90 m", 5400, 0),
        ("2 h 45 m", 9900, 0),
        ("PT-2H-45M", -9900, 0),
        ("PT-2.5S", -3, HALF),
        ("P-1DT-2H", -93_600, 0),
        ("P1DT-2H", 79_200, 0),
        ("P1DT+2H", 93_600, 0),
        ("-PT-5M", 300, 0),
    ] {
        let read = parse_duration(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(read, delta(secs, nanos), "{input}");
    }
}

#[test]
fn text_that_is_no_duration_is_refused_with_a_reason() {
    let digits = "9".repeat(60);
    for (input, reason) in [
        ("90", "the unit is missing; try `90m` or `90s`"),
        ("-90", "the unit is missing; try `-90m` or `-90s`"),
        ("2h 45", "the unit is missing; try `45m` or `45s`"),
        ("-2h 45", "the unit is missing; try `45m` or `45s`"),
        ("90 45m", "the unit is missing; try `90m` or `90s`"),
        ("PT90", "the unit is missing; try `PT90M` or `PT90S`"),
        ("-PT90", "the unit is missing; try `-PT90M` or `-PT90S`"),
        ("PT-90", "the unit is missing; try `PT-90M` or `PT-90S`"),
        ("P90", "the unit is missing; try `P90W` or `P90D`"),
        ("P1DT2H45", "try `P1DT2H45M` or `P1DT2H45S`"),
        ("2:45", "minutes or hours; write `2h45m` or `2m45s`"),
        ("-2:45", "minutes or hours; write `-2h45m` or `-2m45s`"),
        ("10:30 AM", "clock text has three parts"),
        ("2:", "clock text has three parts"),
        ("1:2:3:4", "clock text has three parts"),
        ("two:45:00", "the hours aren't a whole number"),
        ("02:60:00", "the minutes go from `00` to `59`"),
        ("02:5:00", "the minutes go from `00` to `59`"),
        ("02:45:60", "the seconds go from `00` to `59`"),
        ("1y", "a year has no fixed length"),
        ("1 year", "a year has no fixed length"),
        ("3months", "a month has no fixed length"),
        ("P1M", "a month has no fixed length"),
        ("P1Y", "a year has no fixed length"),
        ("", "the text is empty"),
        ("  ", "the text is empty"),
        ("soon", "a number is expected at `soon`"),
        ("-", "a number is expected at the end"),
        ("PT-", "a number is expected at the end"),
        ("--5m", "a number is expected at `-5m`"),
        ("+-5m", "a number is expected at `-5m`"),
        ("2h-45m", "a number is expected at `-45m`"),
        (".5h", "a number is expected at `.5h`"),
        ("1.h", "a number is expected at `1.h`"),
        ("1,5h", "use a point for decimals"),
        ("1,500s", "use a point for decimals"),
        ("PT0,5S", "use a point for decimals"),
        ("02:45:00,5", "use a point for decimals"),
        ("90 min", "unknown unit `min`; write `m`"),
        ("1 hour", "unknown unit `hour`; write `h`"),
        ("2Hours", "unknown unit `Hours`; write `h`"),
        ("3 days", "unknown unit `days`; write `d`"),
        ("2 weeks", "unknown unit `weeks`; write `w`"),
        ("10 sec", "unknown unit `sec`; write `s`"),
        ("5 msec", "unknown unit `msec`; write `ms`"),
        ("5q", "unknown unit `q`; the units are"),
        ("P", "there is nothing after `P`"),
        ("PT", "there is nothing after `T`"),
        ("P1DT", "there is nothing after `T`"),
        ("P1H", "`H` goes after a `T`"),
        ("PT1D", "`D` goes before `T`"),
        ("PT2H 45M", "ISO text has no spaces"),
        ("45m2h", "write each unit once, largest first"),
        ("5m5m", "write each unit once, largest first"),
        ("0.5ns", "finer than a nanosecond"),
        ("9223372036854775807w", "it's too long"),
        ("9223372036854775807s", "it's too long"),
        // Together these are `i128::MIN` nanoseconds, which has no opposite.
        (
            "-PT-2835686391007820528861455061M-55.884105728S",
            "it's too long",
        ),
        (&format!("{digits}s"), "it's too long"),
        (&format!("{digits}:00:00"), "it's too long"),
        (&format!("0.{digits}s"), "finer than a nanosecond"),
    ] {
        let error = parse_duration(input).expect_err(input);
        assert!(error.is_invalid_value(), "{input}");
        assert!(error.message().contains(reason), "{input}: {error}");
    }
}

#[test]
fn a_refusal_quotes_only_the_start_of_a_long_text() {
    for input in [
        "µ".repeat(10_000),
        "9".repeat(10_000),
        format!("1{}", "µ".repeat(10_000)),
        format!("{0}:{0}", "9".repeat(10_000)),
    ] {
        let error = parse_duration(&input).unwrap_err();
        assert!(error.message().chars().count() < 300, "{error}");
    }
}

#[test]
fn both_text_forms_write_and_read_back() {
    for (value, compact, iso) in [
        (delta(9900, 0), "2h45m", "PT2H45M"),
        (delta(93_600, 0), "1d2h", "PT26H"),
        (delta(0, 0), "0s", "PT0S"),
        (delta(-300, 0), "-5m", "-PT5M"),
        (delta(1, HALF), "1s500ms", "PT1.5S"),
        (delta(-3, HALF), "-2s500ms", "-PT2.5S"),
        (delta(0, 1_002_003), "1ms2us3ns", "PT0.001002003S"),
        (
            TimeDelta::MAX,
            "106751991167d7h12m55s807ms",
            "PT2562047788015H12M55.807S",
        ),
        (
            TimeDelta::MIN,
            "-106751991167d7h12m55s807ms",
            "-PT2562047788015H12M55.807S",
        ),
    ] {
        assert_eq!(format_duration(&value), compact);
        assert_eq!(format_duration_iso(&value), iso);
        assert_eq!(parse_duration(compact).unwrap(), value, "{compact}");
        assert_eq!(parse_duration(iso).unwrap(), value, "{iso}");
    }
}

#[test]
fn the_carrier_has_one_form_and_reads_back() {
    for (value, carrier) in [
        (delta(9900, 0), map(&[(1, 9900)])),
        (delta(0, 0), map(&[(1, 0)])),
        (delta(-3, HALF), map(&[(1, -3), (-9, 500_000_000)])),
        (delta(0, 1), map(&[(1, 0), (-9, 1)])),
        (
            TimeDelta::MAX,
            map(&[(1, 9_223_372_036_854_775), (-9, 807_000_000)]),
        ),
        (
            TimeDelta::MIN,
            map(&[(1, -9_223_372_036_854_776), (-9, 193_000_000)]),
        ),
    ] {
        assert_eq!(duration(&value), carrier);
        assert_eq!(as_duration(&carrier), Some(value));
    }
}

#[test]
fn other_carrier_forms_read_as_a_duration() {
    let largest = i128::from(u64::MAX);
    for (carrier, expected) in [
        (map(&[(1, 1), (-3, 500)]), Some(delta(1, HALF))),
        (map(&[(1, 1), (-6, 500_000)]), Some(delta(1, HALF))),
        (map(&[(-9, 5), (1, 1)]), Some(delta(1, 5))),
        (map(&[(1, 1), (-9, 0)]), Some(delta(1, 0))),
        (tagged(13, text("1y")), Some(delta(31_536_000, 0))),
        (tagged(13, text("1y2h")), Some(delta(31_543_200, 0))),
        (tagged(14, array(&[])), Some(delta(0, 0))),
        (tagged(14, array(&[9900])), Some(delta(9900, 0))),
        (tagged(14, array(&[1, 5])), Some(delta(1, 5))),
        (text("2h45m"), Some(delta(9900, 0))),
        (text("1y"), None),
        (text("90"), None),
        (int(90), None),
        (map(&[]), None),
        (map(&[(-9, 5)]), None),
        (map(&[(1, 1), (2, 2)]), None),
        (map(&[(1, 1), (1, 1)]), None),
        (map(&[(1, 1), (-9, 5), (-9, 5)]), None),
        (map(&[(1, 1), (-3, 5), (-9, 5)]), None),
        (map(&[(1, 1), (-3, 1000)]), None),
        (map(&[(1, 1), (-9, 1_000_000_000)]), None),
        (map(&[(1, 1), (-9, -1)]), None),
        (map(&[(1, i128::from(i64::MAX))]), None),
        (map(&[(1, i128::from(i64::MIN))]), None),
        (map(&[(1, largest)]), None),
        (map(&[(1, 1), (-9, largest)]), None),
        (
            tagged(
                TAG_DURATION,
                CborValue::Map(vec![(int(1), CborValue::Float(1.5))]),
            ),
            None,
        ),
        (tagged(TAG_DURATION, text("2h45m")), None),
        (tagged(13, text("soon")), None),
        (tagged(13, int(90)), None),
        (tagged(14, array(&[1, 2, 3])), None),
        (tagged(14, array(&[-1])), Some(delta(-1, 0))),
        (tagged(14, array(&[-3, 500_000_000])), Some(delta(-3, HALF))),
        (tagged(14, array(&[1, 1_000_000_000])), None),
        (tagged(14, array(&[largest])), None),
        (tagged(0, text("2h45m")), None),
        (tagged(101, text("02:45:00.000000")), None),
        (tagged(1004, text("2026-12-24")), None),
    ] {
        assert_eq!(as_duration(&carrier), expected, "{carrier:?}");
    }
}

#[test]
fn a_cell_is_a_length_or_nothing_or_an_error_naming_it() {
    let two = || duration(&delta(7200, 0));
    for (cell, length) in [
        (CborValue::Null, CborValue::Null),
        (text(""), CborValue::Null),
        (text("120m"), two()),
        (two(), two()),
        (tagged(14, array(&[7200])), two()),
        // How serde writes a struct's `TimeDelta` field.
        (array(&[7200, 0]), two()),
        (array(&[-3, 500_000_000]), duration(&delta(-3, HALF))),
        // How serde writes a `std::time::Duration` field; JSON sorts the keys.
        (named(&[("secs", 7200), ("nanos", 0)]), two()),
        (
            named(&[("nanos", 500_000_000), ("secs", 1)]),
            duration(&delta(1, HALF)),
        ),
    ] {
        assert_eq!(duration_cell("len", &cell).unwrap(), length, "{cell:?}");
    }
    let worded = CborValue::Map(vec![(text("secs"), text("1")), (text("nanos"), int(0))]);
    for cell in [
        named(&[]),
        named(&[("secs", 1)]),
        named(&[("secs", 1), ("secs", 1)]),
        named(&[("secs", 1), ("millis", 0)]),
        named(&[("secs", 1), ("nanos", 0), ("more", 0)]),
        named(&[("secs", -1), ("nanos", 0)]),
        named(&[("secs", 1), ("nanos", -1)]),
        named(&[("secs", 1), ("nanos", 1_000_000_000)]),
        named(&[("secs", i128::from(u64::MAX)), ("nanos", 0)]),
        worded,
    ] {
        let error = duration_cell("len", &cell).expect_err(&format!("{cell:?}"));
        assert!(error.message().contains("isn't a duration"), "{error}");
    }
    for (cell, said) in [
        (text("soon"), "`soon`"),
        (int(90), "try `90m` or `90s`"),
        (CborValue::Float(1.5), "try `1.5m` or `1.5s`"),
        (CborValue::Bool(true), "`true` isn't a duration"),
        (array(&[7200]), "isn't a duration"),
        (array(&[1, 2, 3]), "isn't a duration"),
        (tagged(TAG_DURATION, text("2h")), "Tag(1002"),
        (CborValue::Bytes(vec![7; 10_000]), "isn't a duration"),
    ] {
        let error = duration_cell("len", &cell).unwrap_err();
        assert!(error.message().starts_with("`len`: "), "{error}");
        assert!(error.message().contains(said), "{error}");
        assert!(error.message().chars().count() < 300, "{error}");
    }
}

#[test]
fn a_terminal_shows_a_duration_as_people_write_it() {
    for (value, shown) in [
        (duration(&delta(9900, 0)), "2h45m"),
        (tagged(14, array(&[9900])), "2h45m"),
        (tagged(1004, text("2026-12-24")), "2026-12-24"),
    ] {
        assert_eq!(value.render().to_plain(), shown);
    }
}

#[test]
fn a_duration_tag_is_no_date_instant_or_time_of_day() {
    for tag in [TAG_DURATION, 13, 14] {
        assert_eq!(as_time(&tagged(tag, text("02:45:00"))), None, "tag {tag}");
        assert_eq!(as_date(&tagged(tag, text("2026-12-24"))), None, "tag {tag}");
        let instant = tagged(tag, text("2026-12-24T02:45:00Z"));
        assert_eq!(as_instant(&instant), None, "tag {tag}");
    }
}
