//! Expression ids, relation expressions and `sql::concat` on MySQL: see
//! `common/expression_ids.rs`, `common/relation_aggregates.rs` and
//! `common/rhai_concat.rs`.

use vantage_expressions::Expression;
#[allow(unused_imports)]
use vantage_sql::mysql::operation::MysqlOperation;
use vantage_sql::mysql::{AnyMysqlType, MysqlDB, mysql_ident};
use vantage_sql::mysql_expr;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;

async fn connect() -> MysqlDB {
    MysqlDB::connect("mysql://vantage:vantage@localhost:3306/vantage")
        .await
        .unwrap()
}

fn quote(name: &str) -> String {
    format!("`{name}`")
}

const TEXT: &str = "VARCHAR(64)";

fn insert_ignore(table: &str, values: &str) -> String {
    format!("INSERT IGNORE INTO {table} VALUES {values}")
}

fn link_id() -> Expression<AnyMysqlType> {
    mysql_expr!(
        "CONCAT({}, ':', {})",
        (mysql_ident("a")),
        (mysql_ident("b"))
    )
}

expression_ids_tests!(MysqlDB, AnyMysqlType);
relation_aggregates_tests!(MysqlDB, AnyMysqlType);
durations_tests!(
    MysqlDB,
    "TIME(6)",
    "mysql",
    vantage_sql::mysql::vista::register_rule_conditions
);

/// A total is a number of microseconds in MySQL, so what this driver can't follow is refused by
/// name, never compared or read as the number.
#[tokio::test]
async fn a_total_out_of_sight_is_refused() {
    use chrono::TimeDelta;
    use durations::{batch, ruled, run, setup};
    use vantage_dataset::prelude::*;
    use vantage_table::table::{Aggregate, RelationQuery};
    use vantage_table::traits::table_source::TableSource;
    use vantage_types::temporal::duration;

    let db = setup("refused").await;
    let batches = || batch(db.clone(), "refused");
    for (script, named) in [
        (
            r#"sql::expr("{} * 1 > {}", [t.ref("runs").sum("len"), h500])"#,
            "{} * 1 > {}",
        ),
        (
            r#"sql::expr("{} > '500:00:00'", [t.ref("runs").sum("len")])"#,
            "{} > '500:00:00'",
        ),
        (
            r#"sql::expr("GREATEST({}, 5)", [t.ref("runs").sum("len")]) > h500"#,
            "GREATEST({}, 5)",
        ),
        (r#"t.ref("runs").sum("len") > 500"#, "{} > {}"),
        (r#"t.ref("runs").sum("len") > t.column("id")"#, "{} > {}"),
        (
            r#"sql::add(t.ref("runs").sum("len"), sql::expr("5")) > h500"#,
            "({} + {})",
        ),
        (
            r#"sql::div(sql::expr("5"), t.ref("runs").sum("len")) > h500"#,
            "({} / {})",
        ),
    ] {
        let err = ruled(batches(), &format!("table.where(|t| {script})"))
            .await
            .unwrap_err();
        assert!(
            err.contains(named) && err.contains("duration"),
            "{script}: {err}"
        );
    }

    for (than, wanted) in [("1000h", 1), ("1500h", 0)] {
        let script = format!(r#"table.where(|t| t.ref("runs").sum("len") > "{than}")"#);
        assert_eq!(
            ruled(batches(), &script).await.unwrap().len(),
            wanted,
            "{than}"
        );
    }

    let sum = batches()
        .relation_expression(&RelationQuery::new("runs"), &Aggregate::Sum("len".into()))
        .unwrap();
    for (hours, wanted) in [(1000, 1), (1500, 0)] {
        let longer = batches().with_condition(sum.gt(TimeDelta::hours(hours)));
        assert_eq!(
            longer.list_values().await.unwrap().len(),
            wanted,
            "{hours}h"
        );
    }
    // 3959700000000 microseconds, which no one searches for.
    let mut searched = batches().with_column_of::<TimeDelta>("total");
    let total = sum.clone();
    searched = searched.with_expression("total", move |_| total.clone());
    for (text, wanted) in [("full", 1), ("9597", 0)] {
        let search = db.search_table_condition(&searched, text);
        let found = searched
            .clone()
            .with_condition(search)
            .list_values()
            .await
            .unwrap();
        assert_eq!(found.len(), wanted, "{text}");
    }
    let wrapped = mysql_expr!("GREATEST({}, 5)", (sum));
    let unread = batches().with_expression("wrapped", move |_| wrapped.clone());
    let err = unread.list_values().await.unwrap_err().to_string();
    assert!(err.contains("`wrapped`"), "{err}");

    let runs = run(db.clone(), "refused").with_expression("total", |runs| {
        runs.get_sum_query(&runs.columns()["len"].clone())
    });
    let total = duration(&TimeDelta::minutes(65_995));
    let row = runs.get_value("a").await.unwrap().unwrap();
    assert_eq!(row["total"].value(), &total);
    let len = runs.columns()["len"].clone();
    let sum = db
        .aggregate(&runs.select_empty(), "sum", len)
        .await
        .unwrap();
    assert_eq!(sum.value(), &total);

    let texts = Table::<MysqlDB, EmptyEntity>::new("dur_run_refused", db)
        .with_id_column("id")
        .with_column_of::<TimeDelta>("batch_id");
    let err = texts.get_max(&texts.columns()["batch_id"].clone()).await;
    let err = err.unwrap_err().to_string();
    assert!(err.contains("`batch_id`"), "{err}");
}

/// A `TIME` in arithmetic MySQL does by its digits is refused too; what reads it as a time
/// isn't.
#[cfg(all(feature = "vista", feature = "rhai"))]
#[tokio::test]
async fn a_length_read_by_its_digits_is_refused() {
    use durations::{ruled, run, setup};
    use vantage_dataset::prelude::*;
    use vantage_types::temporal::duration;
    use vantage_vista::{FilterOp, VistaFactory};

    let db = setup("digits").await;
    let runs = || run(db.clone(), "digits");
    for (script, named) in [
        (
            r#"sql::expr("(SELECT SUM({}) FROM dur_run_digits)", [t.column("len")]) > h500"#,
            "table.sum",
        ),
        (
            r#"sql::expr("(SELECT {} FROM dur_run_digits) * 2", [sql::max(t.column("len"))]) > h500"#,
            "* 2",
        ),
        (
            r#"sql::expr("(SELECT {} FROM dur_run_digits WHERE {})", [sql::max(t.column("len")), t.column("id") == "b"]) > "2h""#,
            "WHERE {}",
        ),
        (
            r#"sql::expr("({}) > {}", [sql::expr("SELECT {} FROM dur_run_digits WHERE {}", [sql::max(t.column("len")), t.column("id") == "b"]), "2h"])"#,
            "WHERE {}",
        ),
        (r#"sql::expr("{} * 2", [t.column("len")]) > h500"#, "{} * 2"),
        (r#"sql::expr("-{}", [t.column("len")]) > h500"#, "-{}"),
        (r#"sql::fx("ABS", [t.column("len")]) > h500"#, "ABS({})"),
        (
            r#"sql::cast(t.column("len"), "SIGNED") > h500"#,
            "CAST({} AS SIGNED)",
        ),
        (
            r#"sql::expr("{} - {} > {}", [t.column("len"), h500, h500])"#,
            "{} - {} > {}",
        ),
        (r#"t.column("len") > sql::expr("5")"#, "{} > {}"),
        (
            r#"sql::fx("TIME_TO_SEC", [t.sum("len")]) > 5"#,
            "TIME_TO_SEC({})",
        ),
        (
            r#"sql::add(sql::expr("NOW()"), t.column("len")) > h500"#,
            "ADDTIME",
        ),
        (r#"t.column("len") > t.count()"#, "{} > {}"),
        (
            r#"t.column("len") > sql::fx("TIME_TO_SEC", [t.column("len")])"#,
            "{} > {}",
        ),
        (
            r#"sql::coalesce(t.column("len"), t.count()) > h500"#,
            "COALESCE",
        ),
        (
            r#"t.column("len") > sql::mul(t.count(), sql::expr("60"))"#,
            "{} > {}",
        ),
        (
            r#"sql::expr("{} > '2h'", [t.column("len")])"#,
            "as a parameter",
        ),
        (
            r#"sql::expr("{} > '900:00:00'", [t.column("len")])"#,
            "as a parameter",
        ),
        (r#"t.column("len") > sql::expr("'2h'")"#, "as a parameter"),
        (
            r#"sql::fx("ADDTIME", [t.column("len"), t.column("len")]) > h500"#,
            "sql::add",
        ),
        (
            r#"sql::fx("SUBTIME", [t.column("len"), t.column("len")]) < h500"#,
            "sql::sub",
        ),
        (
            r#"sql::expr("NOT ({} < {})", [t.column("len"), h500])"#,
            ".and_()",
        ),
        (
            r#"sql::expr("{} > {} AND {} > {}", [t.column("len"), h500, t.column("id"), "a"])"#,
            ".and_()",
        ),
    ] {
        let err = ruled(runs(), &format!("table.where(|t| {script})"))
            .await
            .unwrap_err();
        assert!(
            err.contains(named) && err.contains("duration"),
            "{script}: {err}"
        );
    }
    for (script, wanted) in [
        (
            r#"sql::fx("TIME_TO_SEC", [t.column("len")]) == 1800000"#,
            vec!["c"],
        ),
        (
            r#"sql::expr("HOUR({})", [t.column("len")]) == 600"#,
            vec!["b"],
        ),
        (
            r#"sql::expr("TIME_FORMAT({}, '%H:%i')", [t.column("len")]) == "500:00""#,
            vec!["c"],
        ),
        (
            r#"sql::concat([t.column("len"), "!"]) == "500:00:00.000000!""#,
            vec!["c"],
        ),
        (
            r#"sql::cast(t.column("len"), "CHAR") == "500:00:00.000000""#,
            vec!["c"],
        ),
        (
            r#"sql::expr("ADDTIME({}, {})", [sql::expr("TIMESTAMP'2026-01-01 00:00:00'"), t.column("len")]) > sql::expr("'2026-01-22'")"#,
            vec!["b"],
        ),
        (r#"t.column("len") > sql::expr("'500:00:00'")"#, vec!["b"]),
        (r#"sql::expr("{} < '-0:04'", [t.column("len")])"#, vec!["a"]),
        (
            r#"sql::expr("IF({}, {}, {})", [t.column("id") == "b", t.column("len"), h500]) > h500"#,
            vec!["b"],
        ),
        (
            r#"sql::expr("{} > '500:00:00'", [t.column("len")])"#,
            vec!["b"],
        ),
        (
            r#"(t.column("len") > h500).or_(t.column("id") == "d")"#,
            vec!["b", "d"],
        ),
    ] {
        let script = format!("table.where(|t| {script})");
        assert_eq!(ruled(runs(), &script).await.unwrap(), wanted, "{script}");
    }

    let yaml = |rhai: &str| {
        let sum = if rhai.contains(r#"alias("s")"#) {
            "  s: {}\n"
        } else {
            ""
        };
        format!(
            "name: grouped\ncolumns:\n  id: {{ type: string, flags: [id] }}\n{sum}mysql:\n  \
             base: base\n  rhai: |\n    base.clear_fields().expression(sql::ident(\"batch_id\")\
             .alias(\"id\")).group_by(sql::ident(\"batch_id\")){rhai}\n"
        )
    };
    let factory = db
        .vista_factory()
        .with_resolver(std::sync::Arc::new(|key: &str| {
            let base = "name: base\ncolumns:\n  id: { type: string, flags: [id] }\n  \
                    len: { type: duration }\nmysql:\n  table: dur_run_digits\n";
            (key == "base").then(|| serde_yaml_ng::from_str(base).unwrap())
        }));
    for (rhai, wanted) in [
        (r#".having(sql::sum(sql::ident("len")) > "1000h")"#, 1),
        (r#".having(sql::sum(sql::ident("len")) > "1100h")"#, 0),
        // The select's own `len` is a count.
        (
            r#".expression(sql::expr("COUNT(*)").alias("len")).having(sql::ident("len") > 3)"#,
            1,
        ),
        (
            r#".expression(sql::expr("COUNT(*)").alias("len")).having(sql::ident("len") > 4)"#,
            0,
        ),
        (
            r#".where(sql::add(sql::ident("len"), sql::ident("len")) > "1100h")"#,
            1,
        ),
        (
            r#".where(sql::add(sql::ident("len"), sql::ident("len")) > "1300h")"#,
            0,
        ),
    ] {
        let grouped = factory.from_yaml(&yaml(rhai)).unwrap();
        assert_eq!(grouped.list_values().await.unwrap().len(), wanted, "{rhai}");
    }
    // MariaDB takes a total's alias alone in an ORDER BY, not in a formula.
    let ordered = factory
        .from_yaml(&yaml(
            r#".expression(sql::sum(sql::ident("len")).alias("s")).order_by(sql::ident("s"), "desc")"#,
        ))
        .unwrap();
    assert_eq!(ordered.list_values().await.unwrap().len(), 1);
    // Past the longest `TIME`, MariaDB sends 838:59:59.999999, which is no `TIME` of MySQL's.
    let far = "SELECT ADDTIME(CAST('800:00:00' AS TIME(6)), CAST('800:00:00' AS TIME(6))) AS far";
    let far = vantage_expressions::ExprDataSource::execute(&db, &mysql_expr!(far)).await;
    let version: String = sqlx::query_scalar("SELECT VERSION()")
        .fetch_one(db.pool())
        .await
        .unwrap();
    if version.contains("MariaDB") {
        let err = far.unwrap_err().to_string();
        assert!(err.contains("`far`"), "{err}");
    } else {
        far.unwrap();
    }
    let by_text = factory.from_yaml(&yaml(
        r#".expression(sql::expr("(SELECT SUM({}))", [sql::ident("len")]).alias("s"))"#,
    ));
    let err = by_text.expect_err("refused").to_string();
    assert!(err.contains("`s`") && err.contains("duration"), "{err}");

    // The range a filter compares is the unit's, not the digits'.
    let long = factory
        .from_yaml(&yaml(
            r#".expression(sql::sum(sql::ident("len")).alias("s"))"#,
        ))
        .unwrap()
        .with_condition(
            "s",
            FilterOp::Eq,
            duration(&chrono::TimeDelta::minutes(65_995)),
        )
        .unwrap();
    assert_eq!(long.list_values().await.unwrap().len(), 1);
}

/// No server: the statement is rendered before a connection is asked for.
#[tokio::test]
async fn a_deep_expression_renders_in_time() {
    use std::time::{Duration, Instant};
    use vantage_expressions::{ExprDataSource, ExpressiveEnum};

    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("mysql://u:p@127.0.0.1:1/db")
        .unwrap();
    let one = || ExpressiveEnum::Nested(Expression::<AnyMysqlType>::new("1", vec![]));
    let mut deep = Expression::new("1", vec![]);
    for _ in 0..64 {
        deep = Expression::new("({} + {})", vec![one(), ExpressiveEnum::Nested(deep)]);
    }
    let started = Instant::now();
    MysqlDB::new(pool).execute(&deep).await.unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

rhai_concat_tests!(
    MysqlDB,
    AnyMysqlType,
    vantage_sql::mysql::statements::MysqlSelect,
    vantage_sql::mysql::statements::select::join::MysqlSelectJoin,
    vantage_sql::condition::MysqlCondition,
    "CONCAT(`a`, {}, `b`)"
);
