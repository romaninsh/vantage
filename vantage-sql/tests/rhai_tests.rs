//! Rhai DSL golden suite: every `tests/rhai-tests/*.rhai` script against its
//! pinned `.sql` output or `.err` message, once per SQL dialect. A golden
//! that no longer matches the renderer fails here.

#[cfg(feature = "rhai")]
#[path = "common/rhai_golden.rs"]
mod golden;

#[cfg(feature = "rhai")]
fn assert_goldens(vendor: &str, eval: impl Fn(&str) -> Result<String, String>) {
    let mismatches = golden::mismatches(vendor, eval);
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n\n"));
}

/// The value `sql::expr("len > {}", [d])` binds for a script's `Duration`.
#[cfg(feature = "rhai")]
fn bound_duration<V: Clone + Send + Sync + 'static>(host: &vantage_rhai::Host) -> V {
    let length = chrono::TimeDelta::minutes(165);
    let expr = host
        .compile(&vantage_rhai::Block::from(
            r#"sql::expr("len > {}", [length])"#,
        ))
        .and_then(|script| {
            script.eval_as::<vantage_sql::rhai_engine::RhaiExpr<V>>(
                &vantage_rhai::Env::new().var("length", vantage_rhai::rhai::Dynamic::from(length)),
            )
        })
        .unwrap();
    match &expr.0.parameters[..] {
        [vantage_expressions::ExpressiveEnum::Scalar(v)] => v.clone(),
        _ => panic!("one bound value expected"),
    }
}

/// `2h45m` in its carrier form.
#[cfg(feature = "rhai")]
fn carrier() -> ciborium::Value {
    vantage_types::temporal::duration(&chrono::TimeDelta::minutes(165))
}

#[cfg(all(feature = "sqlite", feature = "rhai"))]
mod sqlite_tests {
    use vantage_expressions::{ExprDataSource, Expression, ExpressiveEnum};
    use vantage_sql::condition::SqliteCondition;
    use vantage_sql::rhai_engine::{RhaiExpr, RhaiSelect};
    use vantage_sql::sqlite::statements::SqliteSelect;
    use vantage_sql::sqlite::statements::select::join::SqliteSelectJoin;
    use vantage_sql::sqlite::{AnySqliteType, SqliteDB};

    vantage_sql::register_engine!(
        value: AnySqliteType,
        select: SqliteSelect,
        join: SqliteSelectJoin,
        cond: SqliteCondition,
    );

    type Select = RhaiSelect<AnySqliteType, SqliteSelect, SqliteSelectJoin, SqliteCondition>;

    #[test]
    fn every_fixture_matches_its_golden() {
        super::assert_goldens("sqlite", |code| {
            __host()
                .compile(&vantage_rhai::Block::from(code))
                .and_then(|script| script.eval_as::<Select>(&vantage_rhai::Env::new()))
                .map(|select| select.inner.preview())
                .map_err(|e| e.to_string())
        });
    }

    #[test]
    fn or_and_group_renders_parenthesised() {
        let code = r#"
            let a = sql::ident("a");
            (a == 1).and_(sql::ident("b") == 2).or_(sql::ident("c") == 3)
        "#;
        let expr = __host()
            .compile(&vantage_rhai::Block::from(code))
            .and_then(|script| {
                script.eval_as::<vantage_sql::rhai_engine::RhaiExpr<AnySqliteType>>(
                    &vantage_rhai::Env::new(),
                )
            })
            .unwrap();
        assert_eq!(expr.0.preview(), r#"(("a" = 1 AND "b" = 2) OR "c" = 3)"#);
    }

    /// The `sql::` operators build expressions only from builder operands;
    /// plain values compare as Rhai compares them.
    #[test]
    fn plain_values_still_compare_as_bools() {
        let code = r#"
            [
                "dev" == "dev", "dev" != "dev", 1 == 1.0, 2 > 1, 1.5 <= 1,
                "a" < "b", true == true, ["a", "b"].contains("a"), ["a"].contains("c"),
                () == "x", () != "x", () == (), "a" == 1, "a" != 1, [1, "a"] == [1, "a"],
                9007199254740992 == 9007199254740993, 9007199254740992 < 9007199254740993
            ]
        "#;
        let out = __host()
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
        let expr = __host()
            .compile(&vantage_rhai::Block::from(r#"sql::ident("a") == "x""#))
            .and_then(|script| {
                script.eval_as::<vantage_sql::rhai_engine::RhaiExpr<AnySqliteType>>(
                    &vantage_rhai::Env::new(),
                )
            })
            .unwrap();
        assert_eq!(expr.0.preview(), r#""a" = 'x'"#);
    }

    /// The `sql::` operators take any two values, so they must not catch a
    /// `Duration` before its own do, with `Dates` or without.
    #[test]
    fn a_duration_keeps_its_operators_beside_the_sql_ones() {
        let builder = || vantage_rhai::Host::builder(vantage_rhai::Limits::background());
        let hosts = [
            builder().vocab(SqlVocab).build(),
            builder().vocab(vantage_rhai::Dates).vocab(SqlVocab).build(),
            builder().vocab(SqlVocab).vocab(vantage_rhai::Dates).build(),
        ];
        let length = || rhai::Dynamic::from(chrono::TimeDelta::minutes(165));
        let env = vantage_rhai::Env::new()
            .var("len", length())
            .var("same", length());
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
            for src in [r#"sql::ident("len") > len"#, r#"len == sql::ident("len")"#] {
                let sql = run(src).unwrap();
                assert!(sql.is::<RhaiExpr<AnySqliteType>>(), "{src}: {sql:?}");
            }
        }
    }

    /// SQLite has no duration type, and text or a number would be a guess.
    #[tokio::test]
    async fn a_duration_is_refused_with_a_hint_to_pass_seconds() {
        let bound: AnySqliteType = super::bound_duration(__host());
        assert_eq!(bound.value(), &super::carrier());
        let db = SqliteDB::connect("sqlite::memory:").await.unwrap();
        let query = Expression::new("SELECT {}", vec![ExpressiveEnum::Scalar(bound)]);
        let err = db.execute(&query).await.unwrap_err().to_string();
        assert!(err.contains("2h45m") && err.contains(".seconds"), "{err}");
    }
}

#[cfg(all(feature = "postgres", feature = "rhai"))]
mod postgres_tests {
    use vantage_sql::condition::PostgresCondition;
    use vantage_sql::postgres::AnyPostgresType;
    use vantage_sql::postgres::statements::PostgresSelect;
    use vantage_sql::postgres::statements::select::join::PostgresSelectJoin;
    use vantage_sql::rhai_engine::RhaiSelect;

    vantage_sql::register_engine!(
        value: AnyPostgresType,
        select: PostgresSelect,
        join: PostgresSelectJoin,
        cond: PostgresCondition,
    );

    type Select =
        RhaiSelect<AnyPostgresType, PostgresSelect, PostgresSelectJoin, PostgresCondition>;

    #[test]
    fn every_fixture_matches_its_golden() {
        super::assert_goldens("postgres", |code| {
            __host()
                .compile(&vantage_rhai::Block::from(code))
                .and_then(|script| script.eval_as::<Select>(&vantage_rhai::Env::new()))
                .map(|select| select.inner.preview())
                .map_err(|e| e.to_string())
        });
    }

    #[test]
    fn a_duration_reaches_the_driver_as_its_carrier() {
        let bound: AnyPostgresType = super::bound_duration(__host());
        assert_eq!(bound.value(), &super::carrier());
    }
}

#[cfg(all(feature = "mysql", feature = "rhai"))]
mod mysql_tests {
    use vantage_sql::condition::MysqlCondition;
    use vantage_sql::mysql::AnyMysqlType;
    use vantage_sql::mysql::statements::MysqlSelect;
    use vantage_sql::mysql::statements::select::join::MysqlSelectJoin;
    use vantage_sql::rhai_engine::RhaiSelect;

    vantage_sql::register_engine!(
        value: AnyMysqlType,
        select: MysqlSelect,
        join: MysqlSelectJoin,
        cond: MysqlCondition,
    );

    type Select = RhaiSelect<AnyMysqlType, MysqlSelect, MysqlSelectJoin, MysqlCondition>;

    #[test]
    fn every_fixture_matches_its_golden() {
        super::assert_goldens("mysql", |code| {
            __host()
                .compile(&vantage_rhai::Block::from(code))
                .and_then(|script| script.eval_as::<Select>(&vantage_rhai::Env::new()))
                .map(|select| select.inner.preview())
                .map_err(|e| e.to_string())
        });
    }

    #[test]
    fn a_duration_reaches_the_driver_as_its_carrier() {
        let bound: AnyMysqlType = super::bound_duration(__host());
        assert_eq!(bound.value(), &super::carrier());
    }
}
