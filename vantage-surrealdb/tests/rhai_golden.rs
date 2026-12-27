//! Rhai DSL golden suite: every `tests/rhai-tests/*.rhai` script against its
//! pinned `.surql` output or `.err` message. Offline: scripts are rendered,
//! never sent to a database. A golden that no longer matches the renderer
//! fails here.

#![cfg(feature = "rhai")]

#[path = "support/rhai_golden.rs"]
mod golden;

#[test]
fn every_fixture_matches_its_golden() {
    let mismatches = golden::mismatches();
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

#[test]
fn or_and_group_renders_parenthesised() {
    let code = r#"
        let a = surreal::ident("a");
        (a == 1).and_(surreal::ident("b") == 2).or_(surreal::ident("c") == 3)
    "#;
    let host = vantage_rhai::Host::builder(vantage_rhai::Limits::background())
        .vocab_fn(vantage_surrealdb::rhai_engine::register_surreal_onto)
        .build();
    let expr = host
        .compile(&vantage_rhai::Block::from(code))
        .and_then(|script| {
            script.eval_as::<vantage_surrealdb::rhai_engine::RhaiExpr>(&vantage_rhai::Env::new())
        })
        .unwrap();
    assert_eq!(expr.0.preview(), "((a = 1 AND b = 2) OR c = 3)");
}

/// The `surreal::` operators build expressions only from builder operands;
/// plain values compare as Rhai compares them.
#[test]
fn plain_values_still_compare_as_bools() {
    let host = vantage_rhai::Host::builder(vantage_rhai::Limits::background())
        .vocab_fn(vantage_surrealdb::rhai_engine::register_surreal_onto)
        .build();
    let code = r#"
        [
            "dev" == "dev", "dev" != "dev", 1 == 1.0, 2 > 1, 1.5 <= 1,
            "a" < "b", true == true, ["a", "b"].contains("a"), ["a"].contains("c"),
            () == "x", () != "x", () == (), "a" == 1, "a" != 1, [1, "a"] == [1, "a"],
            9007199254740992 == 9007199254740993, 9007199254740992 < 9007199254740993
        ]
    "#;
    let out = host
        .compile(&vantage_rhai::Block::from(code))
        .and_then(|script| script.eval(&vantage_rhai::Env::new()))
        .unwrap();
    let bools: Vec<bool> = out.into_typed_array::<bool>().expect("an array of bools");
    assert_eq!(
        bools,
        [
            true, false, true, true, false, true, true, true, false, false, true, true, false,
            true, true, false, true
        ]
    );
    let expr = host
        .compile(&vantage_rhai::Block::from(r#"surreal::ident("a") == "x""#))
        .and_then(|script| {
            script.eval_as::<vantage_surrealdb::rhai_engine::RhaiExpr>(&vantage_rhai::Env::new())
        })
        .unwrap();
    assert_eq!(expr.0.preview(), r#"a = "x""#);
}

/// The `surreal::` operators take any two values, so they must not catch a
/// `Duration` before its own do, with `Dates` or without.
#[test]
fn a_duration_keeps_its_operators_beside_the_surreal_ones() {
    let register = vantage_surrealdb::rhai_engine::register_surreal_onto;
    let builder = || vantage_rhai::Host::builder(vantage_rhai::Limits::background());
    let hosts = [
        builder().vocab_fn(register).build(),
        builder()
            .vocab(vantage_rhai::Dates)
            .vocab_fn(register)
            .build(),
        builder()
            .vocab_fn(register)
            .vocab(vantage_rhai::Dates)
            .build(),
    ];
    let length = |minutes| vantage_rhai::rhai::Dynamic::from(chrono::TimeDelta::minutes(minutes));
    let env = vantage_rhai::Env::new()
        .var("len", length(165))
        .var("same", length(165));
    for host in &hosts {
        let run = |src: &str| {
            host.compile(&vantage_rhai::Block::from(src))
                .and_then(|script| script.eval(&env))
                .map_err(|e| e.to_string())
        };
        let ok = run(
            r#"len == same && len > "2h" && len != 9900 && len in [1, "x", (), same]
               && len.seconds == 9900 && `${len}` == "2h45m" && len + same == "5h30m""#,
        );
        assert!(ok.unwrap().as_bool().unwrap());
        assert!(run("len > 9900").unwrap_err().contains("9900 of what?"));
        for (src, query) in [
            (r#"surreal::ident("len") > len"#, "len > 2h45m"),
            (r#"len == surreal::ident("len")"#, "2h45m = len"),
            ("surreal::time_now() - len", "(time::now() - 2h45m)"),
            (r#"len + surreal::expr("len")"#, "(2h45m + len)"),
        ] {
            let built = run(src).unwrap();
            let built = built.cast::<vantage_surrealdb::rhai_engine::RhaiExpr>();
            assert_eq!(built.0.preview(), query, "{src}");
        }
    }
}

#[test]
fn a_duration_reaches_the_driver_as_its_carrier() {
    let length = chrono::TimeDelta::minutes(165);
    let host = vantage_rhai::Host::builder(vantage_rhai::Limits::background())
        .vocab_fn(vantage_surrealdb::rhai_engine::register_surreal_onto)
        .build();
    let expr = host
        .compile(&vantage_rhai::Block::from(
            r#"surreal::expr("len > {}", [length])"#,
        ))
        .and_then(|script| {
            script.eval_as::<vantage_surrealdb::rhai_engine::RhaiExpr>(
                &vantage_rhai::Env::new().var("length", vantage_rhai::rhai::Dynamic::from(length)),
            )
        })
        .unwrap();
    let [vantage_expressions::ExpressiveEnum::Scalar(bound)] = &expr.0.parameters[..] else {
        panic!("one bound value expected")
    };
    assert_eq!(bound.value(), &vantage_types::temporal::duration(&length));
}
