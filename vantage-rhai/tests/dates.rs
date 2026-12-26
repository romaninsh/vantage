use std::time::SystemTime;

use chrono::{DateTime, TimeDelta, Timelike, Utc};
use vantage_rhai::rhai::Dynamic;
use vantage_rhai::{Block, Dates, Env, Host, Limits, Template};

fn host() -> Host {
    Host::builder(Limits::Ui).vocab(Dates).build()
}

fn eval<T: Clone + Send + Sync + 'static>(src: &str) -> T {
    host()
        .engine()
        .eval::<T>(src)
        .unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn eval_err(src: &str) -> String {
    match host().engine().eval::<Dynamic>(src) {
        Ok(v) => panic!("{src} should throw, got {v:?}"),
        Err(e) => e.to_string(),
    }
}

fn day(src: &str) -> String {
    eval::<String>(&format!("({src}).to_date_string()"))
}

#[test]
fn date_builds_a_utc_datetime_from_text_or_parts() {
    let d: DateTime<Utc> = eval(r#"date("2026-12-10")"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T00:00:00+00:00");
    let d: DateTime<Utc> = eval("date(2026, 12, 10)");
    assert_eq!(d.to_rfc3339(), "2026-12-10T00:00:00+00:00");
    let d: DateTime<Utc> = eval(r#"date("2026-12-10T10:30:00+02:00")"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T08:30:00+00:00");
    let d: DateTime<Utc> = eval(r#"date("2026-12-10 08:30:00")"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T08:30:00+00:00");
    let d: DateTime<Utc> = eval(r#"date(date("2026-12-10"))"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T00:00:00+00:00");
}

#[test]
fn date_throws_on_text_or_parts_that_are_not_a_date() {
    assert!(eval_err(r#"date("10/12/2026")"#).contains("10/12/2026"));
    assert!(eval_err(r#"date("2026-02-30")"#).contains("2026-02-30"));
    assert!(eval_err("date(2026, 2, 30)").contains("2026-2-30"));
    assert!(eval_err("date(2026, 13, 1)").contains("2026-13-1"));
}

#[test]
fn now_is_an_instant_and_today_is_its_midnight() {
    let before = DateTime::<Utc>::from(SystemTime::now());
    let now: DateTime<Utc> = eval("now()");
    let today: DateTime<Utc> = eval("today()");
    assert!(now >= before && now <= DateTime::<Utc>::from(SystemTime::now()));
    assert_eq!(today.date_naive(), now.date_naive());
    assert_eq!((today.hour(), today.minute(), today.second()), (0, 0, 0));
    assert_eq!(today.nanosecond(), 0);
}

#[test]
fn add_months_clamps_to_the_last_day_of_a_shorter_month() {
    assert_eq!(day(r#"date("2026-01-31").add_months(1)"#), "2026-02-28");
    assert_eq!(day(r#"date("2028-01-31").add_months(1)"#), "2028-02-29");
    assert_eq!(day(r#"date("2026-03-31").add_months(-1)"#), "2026-02-28");
    assert_eq!(day(r#"date("2026-08-31").add_months(13)"#), "2027-09-30");
    assert_eq!(day(r#"date("2028-02-29").add_years(1)"#), "2029-02-28");
    assert_eq!(day(r#"date("2026-01-31").add_months(0)"#), "2026-01-31");
}

#[test]
fn add_days_hours_minutes_seconds_shift_by_signed_offsets() {
    assert_eq!(day(r#"date("2026-12-25").add_days(14)"#), "2027-01-08");
    assert_eq!(day(r#"date("2026-03-01").add_days(-1)"#), "2026-02-28");
    let d: DateTime<Utc> =
        eval(r#"date("2026-12-10").add_hours(2).add_minutes(-30).add_seconds(15)"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T01:30:15+00:00");
    assert!(eval_err(r#"date("2026-12-10").add_days(9223372036854775807)"#).contains("add_days"));
    assert!(
        eval_err(r#"date("2026-12-10").add_months(-9223372036854775807)"#).contains("add_months")
    );
}

#[test]
fn getters_read_the_utc_calendar_and_clock() {
    let src = r#"let d = date("2026-12-10T08:30:15Z"); [d.year, d.month, d.day, d.weekday, d.hour, d.minute, d.second]"#;
    let parts: Vec<i64> = eval::<vantage_rhai::rhai::Array>(src)
        .into_iter()
        .map(|v| v.as_int().unwrap())
        .collect();
    assert_eq!(parts, [2026, 12, 10, 4, 8, 30, 15]);
    assert_eq!(eval::<i64>(r#"date("2026-12-14").weekday"#), 1);
    assert_eq!(eval::<i64>(r#"date("1970-01-02T00:00:01Z").unix"#), 86_401);
}

#[test]
fn start_of_day_and_start_of_month_truncate_in_utc() {
    let d: DateTime<Utc> = eval(r#"date("2026-12-10T23:59:59Z").start_of_day()"#);
    assert_eq!(d.to_rfc3339(), "2026-12-10T00:00:00+00:00");
    let d: DateTime<Utc> = eval(r#"date("2026-12-10T23:59:59Z").start_of_month()"#);
    assert_eq!(d.to_rfc3339(), "2026-12-01T00:00:00+00:00");
}

#[test]
fn days_between_counts_whole_days_from_a_to_b() {
    assert_eq!(
        eval::<i64>(r#"days_between(date("2026-12-10"), date("2026-12-24"))"#),
        14
    );
    assert_eq!(
        eval::<i64>(r#"days_between(date("2026-12-24"), date("2026-12-10"))"#),
        -14
    );
    assert_eq!(
        eval::<i64>(r#"days_between("2026-02-01", date("2026-03-01"))"#),
        28
    );
    assert_eq!(
        eval::<i64>(r#"days_between(date("2026-02-01"), "2026-03-01T00:00:00Z")"#),
        28
    );
    assert_eq!(
        eval::<i64>(r#"days_between("2026-12-10", "2026-12-11T23:00:00Z")"#),
        1
    );
    assert!(eval_err(r#"days_between("soon", date("2026-12-10"))"#).contains("soon"));
}

#[test]
fn comparisons_work_between_datetimes_and_against_date_text() {
    let checks = [
        r#"date("2026-12-10") < date("2026-12-11")"#,
        r#"date("2026-12-10") <= date("2026-12-10")"#,
        r#"date("2026-12-11") > date("2026-12-10")"#,
        r#"date("2026-12-10") >= date("2026-12-10")"#,
        r#"date("2026-12-10") == date(2026, 12, 10)"#,
        r#"date("2026-12-10") != date("2026-12-11")"#,
        r#"date("2026-12-10") == "2026-12-10T00:00:00Z""#,
        r#""2026-12-10" == date("2026-12-10")"#,
        r#"date("2026-12-10") < "2026-12-11""#,
        r#""2026-12-09T23:00:00Z" < date("2026-12-10")"#,
        r#"date("2026-12-10") != "not a date""#,
        r#"!(date("2026-12-10") < "not a date")"#,
        r#"!(date("2026-12-10") == "not a date")"#,
        r#"today() < today().add_months(1)"#,
    ];
    for src in checks {
        assert!(eval::<bool>(src), "{src}");
    }
}

#[test]
fn to_date_string_and_format_render_text() {
    assert_eq!(
        eval::<String>(r#"date("2026-12-10T08:30:00Z").to_date_string()"#),
        "2026-12-10"
    );
    assert_eq!(
        eval::<String>(r#"date("2026-12-10T08:30:00Z").format("%d.%m.%Y %H:%M")"#),
        "10.12.2026 08:30"
    );
    assert!(eval_err(r#"date("2026-12-10").format("%Q")"#).contains("%Q"));
}

#[test]
fn a_datetime_interpolates_and_prints_as_rfc3339() {
    assert_eq!(
        eval::<String>(r#"`due ${date("2026-12-10")}`"#),
        "due 2026-12-10T00:00:00+00:00"
    );
    assert_eq!(
        eval::<String>(r#"date("2026-12-10").to_string()"#),
        "2026-12-10T00:00:00+00:00"
    );
    assert_eq!(eval::<String>(r#"type_of(date("2026-12-10"))"#), "DateTime");
}

/// Every line gives `true`.
fn all_true(checks: &[&str]) {
    for src in checks {
        assert!(eval::<bool>(src), "{src}");
    }
}

#[test]
fn durations_build_from_numbers_and_text() {
    let cases = [
        ("seconds(90)", 90_000),
        ("seconds(0.25)", 250),
        ("minutes(30)", 1_800_000),
        ("hours(1.5)", 5_400_000),
        ("hours(-2)", -7_200_000),
        ("days(1)", 86_400_000),
        ("days(0.5)", 43_200_000),
        (r#"duration("2h30m")"#, 9_000_000),
        (r#"duration("PT2H45M")"#, 9_900_000),
        ("duration(hours(1))", 3_600_000),
    ];
    for (src, millis) in cases {
        assert_eq!(
            eval::<TimeDelta>(src),
            TimeDelta::milliseconds(millis),
            "{src}"
        );
    }
    assert_eq!(eval::<String>("type_of(hours(1))"), "Duration");
    assert!(eval_err(r#"duration("soon")"#).contains("`soon` isn't a duration"));
    assert!(eval_err(r#"duration("90")"#).contains("90m"));
    assert!(eval_err("duration(90)").contains("seconds(90)"));
}

#[test]
fn duration_arithmetic_is_by_length() {
    let hour = TimeDelta::hours(1);
    let nano = TimeDelta::nanoseconds(1);
    let cases = [
        ("hours(2) + minutes(30)", hour * 5 / 2),
        ("hours(2) - hours(3)", -hour),
        ("hours(2) * 3", hour * 6),
        ("hours(2) * 0.75", hour * 3 / 2),
        ("hours(2) / 4", hour / 2),
        ("hours(3) / 1.5", hour * 2),
        ("-hours(1)", -hour),
        ("-(-hours(1))", hour),
        ("let d = hours(1); d += minutes(30); d *= 2; d", hour * 3),
        // A whole factor keeps every nanosecond, however long the duration.
        (
            r#"(days(36500) + duration("1ns")) * 1.0"#,
            TimeDelta::days(36_500) + nano,
        ),
        (
            r#"(days(36500) + duration("1ns")) / 1.0"#,
            TimeDelta::days(36_500) + nano,
        ),
        (r#"duration("2ns") / 3"#, nano),
        (r#"duration("-2ns") / 3"#, -nano),
    ];
    for (src, expected) in cases {
        assert_eq!(eval::<TimeDelta>(src), expected, "{src}");
    }
    assert_eq!(eval::<f64>("duration(\"2h45m\") / minutes(1)"), 165.0);
    assert_eq!(eval::<f64>("hours(1) / hours(-2)"), -0.5);
}

#[test]
fn datetimes_and_durations_combine() {
    let checks = [
        r#"date("2026-12-10") + hours(26) == "2026-12-11T02:00:00Z""#,
        r#"date("2026-12-10") - minutes(1) == "2026-12-09T23:59:00Z""#,
        r#"date("2026-12-11") - date("2026-12-10") == days(1)"#,
        r#"date("2026-12-10") - date("2026-12-11") == -days(1)"#,
        r#"now() - date("2026-01-01") > days(1)"#,
    ];
    all_true(&checks);
    assert_eq!(
        eval::<TimeDelta>(r#"date("2026-12-10T02:00:00.5Z") - date("2026-12-10")"#),
        TimeDelta::milliseconds(7_200_500)
    );
}

#[test]
fn durations_compare_by_length_and_against_duration_text() {
    all_true(&[
        "hours(10) > hours(2)",
        "hours(2) < hours(10)",
        "minutes(60) == hours(1)",
        "minutes(60) != hours(2)",
        "hours(1) >= minutes(60)",
        "hours(1) <= minutes(60)",
        r#"hours(10) > "2h""#,
        r#""10h" > hours(2)"#,
        r#"hours(2) == "120m""#,
        r#""PT2H" == hours(2)"#,
        r#"hours(2) <= "02:00:00""#,
        r#"hours(2) != "soon""#,
        r#""soon" != hours(2)"#,
        r#"!(hours(2) == "soon")"#,
        r#"!(hours(2) < "soon") && !(hours(2) > "soon")"#,
        r#"!("90" < hours(2)) && !("90" >= hours(2))"#,
    ]);
}

#[test]
fn a_duration_reads_as_whole_seconds_and_prints_compactly() {
    assert_eq!(eval::<i64>(r#"duration("2h45m").seconds"#), 9900);
    assert_eq!(eval::<i64>("seconds(1.9).seconds"), 1);
    assert_eq!(eval::<String>("`${hours(2)}`"), "2h");
    assert_eq!(
        eval::<String>(r#"`took ${duration("PT2H45M")}`"#),
        "took 2h45m"
    );
    assert_eq!(eval::<String>("hours(26).to_string()"), "1d2h");
    assert_eq!(eval::<String>("[minutes(5)].to_string()"), "[5m]");
}

#[test]
fn a_template_prints_dates_and_durations_as_a_script_does() {
    for (slot, expected) in [
        (
            r#"${date("2026-12-10")} for ${hours(2)}"#,
            "2026-12-10T00:00:00+00:00 for 2h",
        ),
        ("took ${[minutes(5), (), 1]}", "took [5m, (), 1]"),
        ("${#{ took: [minutes(5)] }}.", r#"#{"took": [5m]}."#),
        (r#"${["a", 1.0, true]}."#, r#"["a", 1.0, true]."#),
        (r#"${"a"} ${1} ${1.0} ${()}."#, "a 1 1.0 ."),
    ] {
        let printed = host().compile(&Template::from(slot)).unwrap();
        let printed = printed.eval_as::<String>(&Env::new()).unwrap();
        assert_eq!(printed, expected, "{slot}");
    }
}

/// A row hands out a `Duration` on every host, also where nothing makes one.
#[test]
fn a_duration_from_a_row_works_on_a_host_without_dates() {
    let host = Host::builder(Limits::Ui).build();
    let env = Env::new()
        .var("len", Dynamic::from(TimeDelta::minutes(165)))
        .var("same", Dynamic::from(TimeDelta::seconds(9900)));
    let run = |src: &str| host.compile(&Block::from(src)).unwrap().eval(&env);
    for src in [
        "len == same",
        "len <= same",
        r#"len > "2h" && "10h" > len"#,
        "len.seconds == 9900",
        r#"`${len}` == "2h45m""#,
        r#"[len].to_string() == "[2h45m]""#,
        r#"type_of(len) == "Duration""#,
        r#"len + same == "5h30m""#,
        r#"-len * 2 / 3 == "-1h50m""#,
        "len / same == 1.0",
    ] {
        assert!(run(src).unwrap().as_bool().unwrap(), "{src}");
    }
    let err = run("minutes(5)").unwrap_err().to_string();
    assert!(err.contains("Function not found"), "{err}");
}

#[test]
fn ordering_a_duration_against_a_number_asks_for_its_unit() {
    for op in ["<", "<=", ">", ">="] {
        for (src, number) in [
            (format!("hours(2) {op} 3600"), "3600"),
            (format!("3600 {op} hours(2)"), "3600"),
            (format!("hours(2) {op} 1.5"), "1.5"),
            (format!("1.5 {op} hours(2)"), "1.5"),
        ] {
            let err = eval_err(&src);
            assert!(
                err.contains(&format!(
                    "{number} of what? Compare with `seconds({number})`"
                )),
                "{src}: {err}"
            );
        }
    }
    all_true(&[
        "!(hours(1) == 3600) && !(3600 == hours(1))",
        "!(hours(1) == 3600.0) && !(3600.0 == hours(1))",
        "hours(1) != 3600 && 3600.0 != hours(1)",
        "!(hours(1) == ()) && () != hours(1)",
        r#"hours(1) in [3600, 1.5, (), "x", minutes(60)]"#,
        r#"!(hours(1) in [3600, 1.5, (), "x"])"#,
        "3600 in [hours(1), 3600]",
        "[1, hours(2)].contains(hours(2))",
    ]);
}

#[test]
fn adding_text_that_reads_as_a_value_asks_to_wrap_it() {
    for (src, wrapped) in [
        (r#"-hours(2) + "30m""#, r#"duration("30m")"#),
        (r#""30m" + hours(2)"#, r#"duration("30m")"#),
        (r#"hours(2) + "02:45:00""#, r#"duration("02:45:00")"#),
        (r#"hours(2) + "2026-12-10""#, r#"date("2026-12-10")"#),
        (
            r#""2026-12-10T00:00:00Z" + hours(2)"#,
            r#"date("2026-12-10T00:00:00Z")"#,
        ),
        (r#"let s = "30m"; s += hours(2); s"#, r#"duration("30m")"#),
        (r#"let d = hours(2); d += "30m"; d"#, r#"duration("30m")"#),
        (r#"date("2026-12-10") + "2h""#, r#"duration("2h")"#),
        (r#""2h" + date("2026-12-10")"#, r#"duration("2h")"#),
    ] {
        let err = eval_err(src);
        assert!(err.contains(wrapped), "{src}: {err}");
    }
    all_true(&[
        r#""took " + hours(2) == "took 2h""#,
        r#"hours(2) + " long" == "2h long""#,
        r#""" + hours(2) == "2h""#,
        r#"let s = "took "; s += hours(2); s == "took 2h""#,
        r#"`2h${hours(1)}` == "2h1h""#,
        r#""due " + date("2026-12-10") == "due 2026-12-10T00:00:00+00:00""#,
        r#"date("2026-12-10") + " due" == "2026-12-10T00:00:00+00:00 due""#,
        r#"let s = "due "; s += date("2026-12-10"); s == "due 2026-12-10T00:00:00+00:00""#,
        // Whitespace at an end means the text is being built up, not summed.
        r#"let s = ""; for d in [hours(2), minutes(5)] { s += d; s += " "; } s == "2h 5m ""#,
        r#""2026-12-10 " + hours(2) == "2026-12-10 2h""#,
        r#""12:30:00 " + hours(1) == "12:30:00 1h""#,
        r#""30m\n" + hours(2) == "30m\n2h""#,
        r#"hours(2) + "\n30m" == "2h\n30m""#,
        r#""2h " + date("2026-12-10") == "2h 2026-12-10T00:00:00+00:00""#,
    ]);
    let long = "12:30:00, ".repeat(20) + "12:30:00";
    all_true(&[
        &format!(r#""{long}" + hours(2) == "{long}2h""#),
        &format!(r#"hours(2) + "{long}" == "2h{long}""#),
    ]);
}

#[test]
fn a_sort_by_length_goes_through_seconds() {
    all_true(&[
        r#"let l = [hours(2), hours(10), minutes(5)]; l.sort(|a, b| (b - a).seconds); l.to_string() == "[10h, 2h, 5m]""#,
    ]);
}

#[test]
fn duration_arithmetic_out_of_range_names_the_operation() {
    let max = "seconds(9223372036854775)";
    let cases = [
        (
            "days(9223372036854775807)".to_string(),
            "days(9223372036854775807)",
        ),
        ("hours(1e300)".to_string(), "hours("),
        ("seconds(0.0 / 0.0)".to_string(), "seconds(NaN)"),
        ("minutes(1.0 / 0.0)".to_string(), "minutes(inf)"),
        (format!("{max} + {max}"), "Duration + Duration"),
        (format!("-{max} - {max}"), "Duration - Duration"),
        (format!("{max} * 2"), "Duration * 2"),
        (format!("{max} * 1e300"), "Duration * "),
        ("hours(1) * (0.0 / 0.0)".to_string(), "Duration * NaN"),
        ("hours(1) / 0".to_string(), "Duration / 0"),
        ("hours(1) / 0.0".to_string(), "Duration / 0"),
        ("hours(1) / 1e-300".to_string(), "Duration / "),
        ("hours(1) / (1.0 / 0.0)".to_string(), "Duration / inf"),
        ("hours(1) / seconds(0)".to_string(), "Duration / Duration"),
        (format!("now() + {max}"), "DateTime + Duration"),
        (format!("now() - {max}"), "DateTime - Duration"),
    ];
    for (src, operation) in cases {
        let err = eval_err(&src);
        assert!(err.contains(operation), "{src}: {err}");
    }
}
