use std::net::IpAddr;

use vantage_rhai::rhai::{Dynamic, Engine, Scope};
use vantage_rhai::{Clock, Dates, Host, Ip, Limits, to_json, ui_host};

/// No vocabulary added: `Ip` must work on a host built the usual way.
fn host() -> Host {
    Host::builder(Limits::Ui).build()
}

fn ip(text: &str, country: Option<&str>) -> Ip {
    Ip::new(text.parse::<IpAddr>().unwrap(), country.map(str::to_string))
}

fn eval<T: Clone + Send + Sync + 'static>(addr: Ip, src: &str) -> T {
    let mut scope = Scope::new();
    scope.push("ip", addr);
    host()
        .engine()
        .eval_with_scope::<T>(&mut scope, src)
        .unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn eval_err(addr: Ip, src: &str) -> String {
    let mut scope = Scope::new();
    scope.push("ip", addr);
    match host().engine().eval_with_scope::<Dynamic>(&mut scope, src) {
        Ok(v) => panic!("{src} should throw, got {v:?}"),
        Err(e) => e.to_string(),
    }
}

fn text(addr: &str, src: &str) -> String {
    eval(ip(addr, None), src)
}

#[test]
fn an_ipv4_mapped_address_equals_and_prints_as_the_ipv4_address() {
    let mapped = ip("::ffff:203.0.113.7", Some("GB"));

    assert_eq!(mapped.to_string(), "203.0.113.7");
    assert!(eval::<bool>(
        mapped.clone(),
        "ip == ip.network(32) && ip.is_v4 && !ip.is_v6"
    ));
    assert_eq!(eval::<String>(mapped, "ip.to_string()"), "203.0.113.7");
}

#[test]
fn an_ipv6_address_prints_in_rfc_5952_form() {
    assert_eq!(
        text("2001:DB8:0:0:0:0:0:1", "ip.to_string()"),
        "2001:db8::1"
    );
    assert_eq!(text("2001:db8::1", "`${ip}`"), "2001:db8::1");
    assert!(eval::<bool>(
        ip("2001:db8::1", None),
        "ip.is_v6 && !ip.is_v4"
    ));
}

#[test]
fn network_clears_all_but_the_first_bits_and_keeps_the_country() {
    assert_eq!(
        text("2001:db8:1:2:3:4:5:6", "ip.network(64).to_string()"),
        "2001:db8:1:2::"
    );
    assert_eq!(
        text("203.0.113.7", "ip.network(24).to_string()"),
        "203.0.113.0"
    );
    assert_eq!(
        eval::<String>(ip("203.0.113.7", Some("gb")), "ip.network(24).country"),
        "GB"
    );
}

#[test]
fn network_accepts_zero_and_the_full_length_and_refuses_anything_beyond() {
    assert_eq!(text("203.0.113.7", "ip.network(0).to_string()"), "0.0.0.0");
    assert_eq!(
        text("203.0.113.7", "ip.network(32).to_string()"),
        "203.0.113.7"
    );
    assert_eq!(text("2001:db8::1", "ip.network(0).to_string()"), "::");
    assert_eq!(
        text("2001:db8::1", "ip.network(128).to_string()"),
        "2001:db8::1"
    );

    for (addr, n) in [("203.0.113.7", "33"), ("203.0.113.7", "-1")] {
        let err = eval_err(ip(addr, None), &format!("ip.network({n})"));
        assert!(err.contains("network") && err.contains("32"), "{n}: {err}");
    }
    let err = eval_err(ip("2001:db8::1", None), "ip.network(129)");
    assert!(err.contains("network") && err.contains("128"), "{err}");
}

#[test]
fn equality_compares_addresses_and_ignores_the_country() {
    let with = ip("203.0.113.7", Some("GB"));
    let without = ip("203.0.113.7", None);
    let mut scope = Scope::new();
    scope.push("a", with);
    scope.push("b", without);
    scope.push("c", ip("203.0.113.8", Some("GB")));

    let engine = host();
    let run = |src: &str| {
        engine
            .engine()
            .eval_with_scope::<bool>(&mut scope.clone(), src)
            .unwrap_or_else(|e| panic!("{src}: {e}"))
    };

    assert!(run("a == b"));
    assert!(!run("a != b"));
    assert!(run("a != c"));
    assert!(!run("a == c"));
    assert!(!run("a == ()"));
    assert!(run("a != ()"));
}

#[test]
fn an_address_compares_with_text_by_its_parsed_address() {
    let run = |addr: &str, src: &str| eval::<bool>(ip(addr, Some("GB")), src);

    assert!(run("203.0.113.7", r#"ip == "203.0.113.7""#));
    assert!(run("203.0.113.7", r#""203.0.113.7" == ip"#));
    assert!(run("203.0.113.7", r#"ip == "::ffff:203.0.113.7""#));
    assert!(run("2001:db8::1", r#""2001:DB8:0:0:0:0:0:1" == ip"#));
    assert!(!run("203.0.113.7", r#"ip == "203.0.113.8""#));
    assert!(run("203.0.113.7", r#"ip != "203.0.113.8""#));
    assert!(run("203.0.113.7", r#""203.0.113.8" != ip"#));
    assert!(!run("203.0.113.7", r#"ip != "203.0.113.7""#));
    assert!(!run("203.0.113.7", r#"ip == "not an address""#));
    assert!(run("203.0.113.7", r#"ip != "not an address""#));
    assert!(!run("203.0.113.7", r#"ip == """#));
    assert!(run("203.0.113.7", r#"ip in ["10.0.0.1", "203.0.113.7"]"#));
    assert!(!run("203.0.113.7", r#"ip in ["10.0.0.1", "nope"]"#));
}

#[test]
fn a_host_built_with_no_vocabulary_or_only_dates_prints_an_address_as_text() {
    assert_eq!(
        text("203.0.113.7", r#"ip + "|" + `${ip}`"#),
        "203.0.113.7|203.0.113.7"
    );
    let shared: String = {
        let mut scope = Scope::new();
        scope.push("ip", ip("::ffff:203.0.113.7", None));
        ui_host()
            .engine()
            .eval_with_scope(&mut scope, r#"ip + "|""#)
            .unwrap()
    };
    assert_eq!(shared, "203.0.113.7|");

    let mut engine = Engine::new();
    Dates::register_with(&mut engine, Clock::system());
    let mut scope = Scope::new();
    scope.push("ip", ip("2001:DB8::1", None));
    let dates_only: String = engine
        .eval_with_scope(&mut scope, r#"ip + "|" + `${ip}`"#)
        .unwrap();
    assert_eq!(dates_only, "2001:db8::1|2001:db8::1");
}

#[test]
fn an_address_joins_text_on_either_side() {
    assert_eq!(text("203.0.113.7", r#"ip + "|x""#), "203.0.113.7|x");
    assert_eq!(text("203.0.113.7", r#""x|" + ip"#), "x|203.0.113.7");
    assert_eq!(
        text("::ffff:203.0.113.7", r#"ip + "|" + "ua""#),
        "203.0.113.7|ua"
    );
}

#[test]
fn the_country_reads_as_text_when_known_and_unit_when_not() {
    assert_eq!(
        eval::<String>(ip("203.0.113.7", Some("gb")), "ip.country"),
        "GB"
    );
    assert!(eval::<Dynamic>(ip("203.0.113.7", None), "ip.country").is_unit());
    assert!(eval::<Dynamic>(ip("203.0.113.7", Some("")), "ip.country").is_unit());
}

#[test]
fn an_address_in_a_row_is_stored_as_its_canonical_text_without_the_country() {
    let mut scope = Scope::new();
    scope.push("ip", ip("2001:DB8::1", Some("GB")));
    let row = host()
        .engine()
        .eval_with_scope::<Dynamic>(&mut scope, "#{ ip: ip, country: ip.country }")
        .unwrap();

    assert_eq!(
        to_json(&row),
        serde_json::json!({ "ip": "2001:db8::1", "country": "GB" })
    );
}
