//! Durations past the vista contract, on the dialects that have a type for them: totals through
//! roll-ups and script expressions, and what a script compares a `Duration` with.
//!
//! The invoking module defines `async fn connect()` and `TEXT`, as for `relation_aggregates.rs`,
//! and passes the column type that holds a duration, the dialect's YAML block and its
//! `register_rule_conditions`. Each test has its own tables:
//!
//! - `dur_batch_<suffix>(id)`: "empty" and "full";
//! - `dur_run_<suffix>(id, batch_id, len)`: batch "full" has a -5m, b 600h, c 500h and d null.
//!   The sum is more than a MySQL `TIME` holds.

macro_rules! durations_tests {
    ($db:ty, $len:literal, $block:literal, $register:path) => {
      mod durations {
        use super::*;
        use chrono::TimeDelta;
        use ciborium::Value as CborValue;
        use vantage_dataset::prelude::*;
        use vantage_table::sorting::SortDirection;
        use vantage_table::table::{Aggregate, RelationQuery, RollupOp};
        use vantage_table::traits::table_source::TableSource;
        use vantage_types::temporal::duration;

        type T = Table<$db, EmptyEntity>;

        const ROLLUPS: [(&str, RollupOp); 4] = [
            ("sum", RollupOp::Sum),
            ("avg", RollupOp::Avg),
            ("min", RollupOp::Min),
            ("max", RollupOp::Max),
        ];

        fn minutes(n: i64) -> CborValue {
            duration(&TimeDelta::minutes(n))
        }

        /// What each of [`ROLLUPS`] gives over batch "full".
        fn full(op: &str) -> CborValue {
            minutes(match op {
                "sum" => 65_995,
                "min" => -5,
                "max" => 36_000,
                _ => return duration(&TimeDelta::seconds(1_319_900)),
            })
        }

        pub(super) async fn setup(suffix: &str) -> $db {
            let db = connect().await;
            for sql in [
                format!("DROP TABLE IF EXISTS dur_run_{suffix}"),
                format!("DROP TABLE IF EXISTS dur_batch_{suffix}"),
                format!("CREATE TABLE dur_batch_{suffix} (id {TEXT} PRIMARY KEY)"),
                format!(
                    "CREATE TABLE dur_run_{suffix} \
                     (id {TEXT} PRIMARY KEY, batch_id {TEXT}, len {})",
                    $len
                ),
                format!("INSERT INTO dur_batch_{suffix} VALUES ('empty'), ('full')"),
                format!(
                    "INSERT INTO dur_run_{suffix} VALUES ('a', 'full', '-00:05:00'), \
                     ('b', 'full', '600:00:00'), ('c', 'full', '500:00:00'), ('d', 'full', NULL)"
                ),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(db.pool()).await.unwrap();
            }
            db
        }

        pub(super) fn run(db: $db, suffix: &str) -> T {
            Table::new(format!("dur_run_{suffix}"), db)
                .with_id_column("id")
                .with_column_of::<String>("batch_id")
                .with_column_of::<TimeDelta>("len")
        }

        pub(super) fn batch(db: $db, suffix: &'static str) -> T {
            Table::new(format!("dur_batch_{suffix}"), db)
                .with_id_column("id")
                .with_many("runs", "batch_id", move |db| run(db, suffix))
        }

        async fn cell(table: &T, id: &str, column: &str) -> CborValue {
            let row = table.get_value(&id.to_string()).await.unwrap().unwrap();
            row[column].value().clone()
        }

        /// Whether or not the roll-up column declares its type.
        #[tokio::test]
        async fn duration_rollups_are_exact_and_an_empty_sum_is_zero() {
            let mut table = batch(setup("rollup").await, "rollup");
            for (name, op) in ROLLUPS {
                let declared = format!("{name}_declared");
                table = table
                    .with_rollup(name, "runs", op, Some("len"), None)
                    .unwrap()
                    .with_column_of::<TimeDelta>(&declared)
                    .with_rollup(&declared, "runs", op, Some("len"), None)
                    .unwrap();
            }
            for (name, _) in ROLLUPS {
                let none = match name {
                    "sum" => minutes(0),
                    _ => CborValue::Null,
                };
                for column in [name.to_string(), format!("{name}_declared")] {
                    assert_eq!(cell(&table, "full", &column).await, full(name), "{column}");
                    assert_eq!(cell(&table, "empty", &column).await, none, "{column}");
                }
            }
        }

        #[tokio::test]
        async fn duration_aggregates_over_a_limited_relation() {
            let db = setup("limit").await;
            let mut table = batch(db.clone(), "limit");
            let measured = table
                .data_source()
                .expression_condition(Expression::new("len IS NOT NULL", vec![]))
                .unwrap();
            let longest = || {
                RelationQuery::new("runs")
                    .with_condition(measured.clone())
                    .with_order("len", SortDirection::Descending)
                    .with_limit(2)
            };
            let len = || "len".to_string();
            for (name, aggregate) in [
                ("sum", Aggregate::Sum(len())),
                ("avg", Aggregate::Avg(len())),
                ("min", Aggregate::Min(len())),
                ("first", Aggregate::First(len())),
            ] {
                table = table.with_relation_column(name, longest(), aggregate).unwrap();
            }
            // MariaDB correlates no derived table, so a total of a limited relation, of numbers
            // too, is an error there.
            let version: String = sqlx::query_scalar("SELECT VERSION()")
                .fetch_one(db.pool())
                .await
                .unwrap();
            if version.contains("MariaDB") {
                let err = table.list_values().await.unwrap_err().to_string();
                assert!(err.contains("Unknown column"), "{err}");
                return;
            }
            for (name, wanted) in [("sum", 66_000), ("avg", 33_000), ("min", 30_000), ("first", 36_000)] {
                assert_eq!(cell(&table, "full", name).await, minutes(wanted), "{name}");
            }
            assert_eq!(cell(&table, "empty", "sum").await, minutes(0));
        }

        #[tokio::test]
        async fn a_table_sums_no_durations_to_zero() {
            let db = setup("sum").await;
            let runs = run(db.clone(), "sum");
            let len = runs.columns()["len"].clone();
            assert_eq!(runs.get_sum(&len).await.unwrap().value(), &full("sum"));
            let none = runs.clone().with_condition(runs["batch_id"].eq("empty"));
            assert_eq!(none.get_sum(&len).await.unwrap().value(), &minutes(0));

            let std = T::new("dur_run_sum", db)
                .with_id_column("id")
                .with_column_of::<std::time::Duration>("len");
            let len = std.columns()["len"].clone();
            assert_eq!(std.get_sum(&len).await.unwrap().value(), &full("sum"));
            let long = std.clone().with_condition(std["len"].gt(TimeDelta::hours(550)));
            assert_eq!(long.get_sum(&len).await.unwrap().value(), &minutes(36_000));
        }

        /// The sum is also longer than any value the column takes.
        #[cfg(all(feature = "vista", feature = "rhai"))]
        #[tokio::test]
        async fn an_expression_total_is_a_duration_a_filter_compares() {
            use vantage_vista::{FilterOp, VistaFactory};

            let name = "dur_run_expr";
            let db = setup("expr").await;
            let vista = db
                .vista_factory()
                .from_yaml(&format!(
                    "name: {name}\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                     len: {{ type: duration }}\n  \
                     sum: {{ type: duration, expr: 'table.sum(\"len\")' }}\n  \
                     avg: {{ type: duration, expr: 'table.avg(\"len\")' }}\n  \
                     min: {{ type: duration, expr: 'table.min(\"len\")' }}\n  \
                     max: {{ type: duration, expr: 'table.max(\"len\")' }}\n  \
                     half: {{ expr: 'sql::div(table.sum(\"len\"), sql::expr(\"2\"))' }}\n  \
                     twice: {{ expr: 'sql::add(table.column(\"len\"), table.column(\"len\"))' }}\n  \
                     other: {{ type: duration, expr: 'sql::nullif(table.column(\"len\"), sql::expr(\"NULL\"))' }}\n  \
                     running: {{ expr: 'sql::window().apply(sql::sum(sql::case_when()\
                     .when(table.column(\"id\") != \"z\", table.column(\"len\")).expr()))' }}\n  \
                     either: {{ expr: 'sql::case_when().when(table.column(\"id\") != \"a\", \
                     table.sum(\"len\")).else_(table.column(\"len\")).expr()' }}\n\
                     {}:\n  table: {name}\n",
                    $block
                ))
                .unwrap();
            let row = vista.get_value("a").await.unwrap().unwrap();
            for (op, _) in ROLLUPS {
                assert_eq!(row[op], full(op), "{op}");
            }
            assert_eq!(row["half"], duration(&TimeDelta::seconds(1_979_850)));
            assert_eq!(row["twice"], minutes(-10));
            assert_eq!(row["other"], minutes(-5));
            assert_eq!(row["either"], minutes(-5));
            let rows = vista.list_values().await.unwrap();
            assert_eq!(rows["d"]["either"], full("sum"));
            assert_eq!(rows["d"]["running"], full("sum"));
            let left = async |column: &str, op, value| {
                let left = vista.clone().with_condition(column, op, value).unwrap();
                let rows = left.list_values().await.unwrap();
                rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
            };
            let text = |s: &str| CborValue::Text(s.into());
            assert_eq!(left("twice", FilterOp::Gt, minutes(66_000)).await, ["b"]);
            // No value is null, not a run of no length.
            sqlx::query("INSERT INTO dur_run_expr VALUES ('z', NULL, '00:00:00')")
                .execute(db.pool())
                .await
                .unwrap();
            assert!(left("len", FilterOp::Eq, text("")).await.is_empty());
            assert_eq!(left("len", FilterOp::Is, text("")).await, ["d"]);
            sqlx::query("DELETE FROM dur_run_expr WHERE id = 'z'")
                .execute(db.pool())
                .await
                .unwrap();
            for (op, value, matches) in [
                (FilterOp::Eq, full("sum"), true),
                (FilterOp::Gt, text("1000h"), true),
                (FilterOp::Gt, text("1100h"), false),
                (FilterOp::Lt, text("2h"), false),
                (FilterOp::Is, full("sum"), true),
                (FilterOp::InSet, CborValue::Array(vec![text("1h"), full("sum")]), true),
            ] {
                let label = format!("{op:?} {value:?}");
                let rows = left("sum", op, value).await.len();
                assert_eq!(rows, if matches { 4 } else { 0 }, "{label}");
            }
        }

        /// A `base:` vista reads its base's total as one, declared or not. What can't hold a
        /// comparable duration is refused at load.
        #[cfg(all(feature = "vista", feature = "rhai"))]
        #[tokio::test]
        async fn a_spec_carries_a_total_and_refuses_a_misplaced_duration() {
            use vantage_vista::{FilterOp, VistaFactory};

            let name = "dur_run_spec";
            let db = setup("spec").await;
            let base = format!(
                "name: base\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  \
                 len: {{ type: duration }}\n  \
                 declared: {{ type: duration, expr: 'table.sum(\"len\")' }}\n  \
                 plain: {{ expr: 'table.sum(\"len\")' }}\n\
                 {}:\n  table: {name}\n",
                $block
            );
            let factory = db.vista_factory().with_resolver(std::sync::Arc::new(move |key: &str| {
                (key == "base").then(|| serde_yaml_ng::from_str(&base).unwrap())
            }));
            let derived = factory
                .from_yaml(&format!(
                    "name: derived\ncolumns:\n  longest: {{ expr: 'table.max(\"plain\")' }}\n\
                     {}:\n  base: base\n  inherit:\n    columns: [id, declared, plain]\n",
                    $block
                ))
                .unwrap();
            let row = derived.get_value("a").await.unwrap().unwrap();
            for column in ["declared", "plain", "longest"] {
                assert_eq!(row[column], full("sum"), "{column}");
                for (hours, matches) in [(1000, 4), (1100, 0)] {
                    let than = duration(&TimeDelta::hours(hours));
                    let left = derived.clone().with_condition(column, FilterOp::Gt, than).unwrap();
                    let rows = left.list_values().await.unwrap().len();
                    assert_eq!(rows, matches, "{column} > {hours}h");
                }
            }

            // The transform names the base's columns, which are the table's.
            let grouped = factory
                .from_yaml(&format!(
                    "name: grouped\ncolumns:\n  id: {{ type: string, flags: [id] }}\n  s: {{}}\n\
                     {}:\n  base: base\n  rhai: |\n    \
                     base.clear_fields().expression(sql::ident(\"batch_id\").alias(\"id\"))\
                     .expression(sql::sum(sql::ident(\"len\")).alias(\"s\"))\
                     .group_by(sql::ident(\"batch_id\"))\n",
                    $block
                ))
                .unwrap();
            let row = grouped.get_value("full").await.unwrap().unwrap();
            assert_eq!(row["s"], full("sum"));
            for (hours, matches) in [(1000, 1), (1100, 0)] {
                let than = duration(&TimeDelta::hours(hours));
                let left = grouped.clone().with_condition("s", FilterOp::Gt, than).unwrap();
                assert_eq!(left.list_values().await.unwrap().len(), matches, "{hours}h");
            }

            for (columns, column) in [
                ("id: { type: duration, flags: [id] }", "`id`"),
                (
                    "id: { type: string, flags: [id] }\n  \
                     took: { type: duration, nested_path: doc.took }",
                    "`took`",
                ),
            ] {
                let yaml = format!("name: {name}\ncolumns:\n  {columns}\n{}:\n  table: {name}\n", $block);
                let err = factory.from_yaml(&yaml).err().expect(columns).to_string();
                assert!(err.contains(column) && err.contains("duration"), "{err}");
            }

            // Text is no stored duration, though it could be read as one.
            let texts = run(db, "spec")
                .with_column_of::<TimeDelta>("text")
                .with_expression("text", |_| Expression::new("'PT2H'", vec![]));
            let err = texts.list_values().await.unwrap_err().to_string();
            assert!(err.contains("`text`"), "{err}");
        }

        #[cfg(all(feature = "vista", feature = "rhai"))]
        #[tokio::test]
        async fn a_script_compares_a_duration() {
            let db = setup("script").await;
            let runs = || {
                run(db.clone(), "script")
                    .with_one("same", "id", |db| run(db, "script"))
                    .with_column_of::<TimeDelta>("same.len")
                    .with_imported_column("same.len")
                    .unwrap()
            };
            // A dotted column; the half hour could be a time of day.
            sqlx::query("INSERT INTO dur_run_script VALUES ('e', NULL, '00:30:00')")
                .execute(db.pool())
                .await
                .unwrap();
            assert_eq!(cell(&runs(), "b", "same.len").await, minutes(36_000));
            assert_eq!(cell(&runs(), "e", "same.len").await, minutes(30));
            sqlx::query("DELETE FROM dur_run_script WHERE id = 'e'")
                .execute(db.pool())
                .await
                .unwrap();
            for (script, wanted) in [
                (r#"table.where(|t| t.where("len", h500))"#, vec!["c"]),
                (r#"table.where(|t| t.where("len", "500h"))"#, vec!["c"]),
                (r#"table.where(|t| t.where("len", "is", h500))"#, vec!["c"]),
                (r#"table.where(|t| t.where("len", "in", [h500, "600h"]))"#, vec!["b", "c"]),
                (r#"table.where("len", h500)"#, vec!["c"]),
                (r#"table.where("len", "500h")"#, vec!["c"]),
                (r#"table.where("len", "is", "500h")"#, vec!["c"]),
                (r#"table.where("len", "is_not", "500h")"#, vec!["a", "b", "d"]),
                (r#"table.where("len", "in", ["500h", "600h"])"#, vec!["b", "c"]),
                (r#"table.where("same.len", "500h")"#, vec!["c"]),
                (r#"table.with_condition(sql::ident("len") > h500)"#, vec!["b"]),
                (r#"table.with_condition(h500 >= sql::ident("len"))"#, vec!["a", "c"]),
                (r#"table.with_condition(sql::expr("len > {}", [h500]))"#, vec!["b"]),
                // -5m0.5s: with the fraction lost, `a` isn't longer.
                (r#"table.with_condition(sql::expr("len > {}", [half]))"#, vec!["a", "b", "c"]),
            ] {
                assert_eq!(ruled(runs(), script).await.unwrap(), wanted, "{script}");
            }
            let batches = || {
                batch(db.clone(), "script")
                    .with_rollup("sum", "runs", RollupOp::Sum, Some("len"), None)
                    .unwrap()
                    .with_column_of::<TimeDelta>("declared")
                    .with_rollup("declared", "runs", RollupOp::Sum, Some("len"), None)
                    .unwrap()
            };
            for script in [
                r#"table.where("sum", total)"#,
                r#"table.where("declared", total)"#,
                r#"table.where("declared", "1099h55m")"#,
                r#"table.where(|t| t.ref("runs").where("len", h500).exists())"#,
                r#"table.where(|t| t.ref("runs").where("len", "in", ["500h"]).exists())"#,
                r#"table.where(|t| t.ref("runs").where("len", "is", "500h").exists())"#,
                r#"table.where(|t| t.ref("runs").sum("len") > h500 + h500)"#,
                r#"table.where(|t| t.ref("runs").where(sql::expr("id <> ')'")).sum("len") == total)"#,
                // Half is 549h57m30s; without the longest run it's 499h55m.
                r#"table.where(|t| sql::div(t.ref("runs").sum("len"), sql::expr("2")) > h500)"#,
                r#"table.where(|t| sql::sub(t.ref("runs").sum("len"), t.ref("runs").max("len")) < h500)"#,
                r#"table.where(|t| sql::coalesce(t.ref("runs").max("len"), t.ref("runs").min("len")) > h500)"#,
                r#"table.where(|t| sql::expr("{} > {}", [t.ref("runs").sum("len"), h500]))"#,
                r#"table.where(|t| sql::expr("{} BETWEEN {} AND {}", [t.ref("runs").sum("len"), h500, h500 * 3]))"#,
            ] {
                assert_eq!(ruled(batches(), script).await.unwrap(), ["full"], "{script}");
            }
            for script in [
                r#"table.where(|t| t.ref("runs").where(sql::expr("id <> ')'")).sum("len") > h500 * 3)"#,
                r#"table.where(|t| sql::div(t.ref("runs").sum("len"), sql::expr("2")) > h500 * 2)"#,
                r#"table.where(|t| sql::sub(t.ref("runs").sum("len"), t.ref("runs").max("len")) > h500)"#,
                r#"table.where(|t| sql::coalesce(t.ref("runs").max("len"), t.ref("runs").min("len")) > h500 * 2)"#,
                r#"table.where(|t| sql::expr("{} > {}", [t.ref("runs").sum("len"), h500 * 3]))"#,
                r#"table.where(|t| sql::expr("{} BETWEEN {} AND {}", [t.ref("runs").sum("len"), h500 * 3, h500 * 4]))"#,
            ] {
                assert!(ruled(batches(), script).await.unwrap().is_empty(), "{script}");
            }
            for script in [
                r#"table.where(|t| t.where("len", 90))"#,
                r#"table.where(|t| t.where("len", "in", ["soon"]))"#,
                r#"table.where("len", 90)"#,
                r#"table.where("len", "in", ["soon"])"#,
            ] {
                let err = ruled(runs(), script).await.unwrap_err();
                assert!(err.contains("`len`"), "{script}: {err}");
            }
            // Read as null, a blank would match the run without a length.
            for script in [
                r#"table.where("len", "in", ["", "500h"])"#,
                r#"table.where(|t| t.where("len", ""))"#,
                r#"table.where(|t| t.where("len", "is", ""))"#,
                r#"table.where(|t| t.where("len", "is_not", ""))"#,
                r#"table.where(|t| t.where("len", "in", [""]))"#,
                r#"table.where(|t| or(t.where("id", "a"), t.where("len", "is", "")))"#,
            ] {
                let err = ruled(runs(), script).await.expect_err(script);
                assert!(err.contains("where(len): the value is empty"), "{script}: {err}");
            }
            for script in [
                r#"table.where(|t| t.ref("runs").where("len", "").count() == 0)"#,
                r#"table.where(|t| t.ref("runs").where("len", "is", "").exists())"#,
                r#"table.where(|t| t.ref("runs").where("len", "in", [""]).count() == 0)"#,
            ] {
                let err = ruled(batches(), script).await.expect_err(script);
                assert!(err.contains("where(len): the value is empty"), "{script}: {err}");
            }
            let compared = r#"table.where(|t| t.column("len") == "")"#;
            ruled(runs(), compared).await.expect_err("a blank compared with a length");
        }

        /// The ids of the rows a rule script leaves.
        #[cfg(all(feature = "vista", feature = "rhai"))]
        pub(super) async fn ruled(table: T, script: &str) -> std::result::Result<Vec<String>, String> {
            use vantage_rhai::rhai::Dynamic;
            use vantage_rhai::{Env, Host, Limits};
            use vantage_table::rule::{RuleCodec, TableRuleTarget};
            use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

            let host = Host::builder(Limits::background())
                .vocab_fn(register_rule_vocab)
                .vocab_fn($register)
                .build();
            let codec = RuleCodec::<$db> {
                to_cbor: |_| CborValue::Null,
                from_cbor: <$db as TableSource>::Value::from,
                id_cbor: |_| CborValue::Null,
            };
            let env = Env::new()
                .var("h500", Dynamic::from(TimeDelta::hours(500)))
                .var("total", Dynamic::from(TimeDelta::minutes(65_995)))
                .var("half", Dynamic::from(TimeDelta::milliseconds(-300_500)));
            let target = TableRuleTarget::new(table, codec);
            let handle = RuleHandle::new(Box::new(target.clone()));
            eval_rule_script(&host, script, env, &handle).map_err(|e| format!("{e:?}"))?;
            let rows = target.into_table().list_values().await;
            let mut ids: Vec<String> = rows.map_err(|e| e.to_string())?.into_keys().collect();
            ids.sort();
            Ok(ids)
        }
      }
    };
}
