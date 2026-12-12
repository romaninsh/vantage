//! Relation rules with `or()` / `and()`, `in` in a relation's `where`, and
//! `t.where(..)` on the row inside a closure: a rule script narrows a table
//! through the dialect's rule vocabulary, and the rows it leaves are read
//! back.
//!
//! The invoking module defines `async fn connect()`, `TEXT` and
//! `fn insert_ignore(table, values)`, as for `relation_aggregates.rs`, and
//! passes the dialect's `register_rule_conditions`. The `rr_*` tables are
//! shared by every test and filled once:
//!
//! - `rr_project(id, company_id)`: 1 (1), 2 (2), 3 (NULL), 4 (3);
//! - `rr_member(id, project_id, user_id)`: project 1 has user 10, 2 has 20,
//!   3 has 10 and 20;
//! - `rr_follower(id, project_id, user_id)`: project 2 has user 10, 4 has 30.

macro_rules! relation_rules_or_tests {
    ($db:ty, $value:ty, $register:path) => {
      #[cfg(all(feature = "vista", feature = "rhai"))]
      mod relation_rules_or {
        use super::*;
        use ciborium::Value as CborValue;
        use vantage_dataset::prelude::*;
        use vantage_rhai::{Env, Host, Limits};
        use vantage_table::rule::{RuleCodec, TableRuleTarget};
        use vantage_vista::rhai::{RuleHandle, RuleVerb, eval_rule_script, register_rule_vocab};

        type T = Table<$db, EmptyEntity>;

        async fn setup() -> $db {
            let db = connect().await;
            let tables = [
                "rr_project (id INTEGER PRIMARY KEY, company_id INTEGER)",
                "rr_member (id INTEGER PRIMARY KEY, project_id INTEGER, user_id INTEGER)",
                "rr_follower (id INTEGER PRIMARY KEY, project_id INTEGER, user_id INTEGER)",
            ];
            let rows = [
                ("rr_project", "(1, 1), (2, 2), (3, NULL), (4, 3)"),
                ("rr_member", "(1, 1, 10), (2, 2, 20), (3, 3, 10), (4, 3, 20)"),
                ("rr_follower", "(1, 2, 10), (2, 4, 30)"),
            ];
            let statements = tables
                .iter()
                .map(|t| format!("CREATE TABLE IF NOT EXISTS {}", t.replace("TEXT", TEXT)))
                .chain(rows.iter().map(|(t, v)| insert_ignore(t, v)));
            for sql in statements {
                let run = || sqlx::query(sqlx::AssertSqlSafe(sql.clone())).execute(db.pool());
                if run().await.is_err() {
                    run().await.unwrap();
                }
            }
            db
        }

        fn project(db: $db) -> T {
            Table::new("rr_project", db)
                .with_id_column("id")
                .with_column_of::<i64>("company_id")
                .with_many("members", "project_id", member)
                .with_many("followers", "project_id", follower)
        }

        fn member(db: $db) -> T {
            Table::new("rr_member", db)
                .with_id_column("id")
                .with_column_of::<i64>("project_id")
                .with_column_of::<i64>("user_id")
                .with_expression("user_plus_zero", |_| {
                    vantage_expressions::Expression::<$value>::new("user_id + 0", vec![])
                })
        }

        fn follower(db: $db) -> T {
            Table::new("rr_follower", db)
                .with_id_column("id")
                .with_column_of::<i64>("project_id")
                .with_column_of::<i64>("user_id")
        }

        /// The projects `script` leaves, and the conditions it added as
        /// the access explanation describes them.
        async fn ruled(script: &str) -> vantage_core::Result<(Vec<String>, Vec<String>)> {
            let host = Host::builder(Limits::background())
                .vocab_fn(register_rule_vocab)
                .vocab_fn($register)
                .build();
            let codec = RuleCodec::<$db> {
                to_cbor: |_| CborValue::Null,
                from_cbor: |_| unreachable!("the rules only use closures"),
                id_cbor: |_| CborValue::Null,
            };
            let target = TableRuleTarget::new(project(setup().await), codec);
            let handle = RuleHandle::new(Box::new(target.clone()));
            eval_rule_script(&host, script, Env::new(), &handle)?;
            let described = handle
                .verbs()
                .into_iter()
                .filter_map(|verb| match verb {
                    RuleVerb::Condition { described } => Some(described),
                    _ => None,
                })
                .collect();
            let mut ids: Vec<String> = target
                .into_table()
                .list_values()
                .await
                .unwrap()
                .into_keys()
                .collect();
            ids.sort();
            Ok((ids, described))
        }

        async fn ids(script: &str) -> Vec<String> {
            ruled(script).await.unwrap().0
        }

        async fn load_error(script: &str) -> String {
            format!("{:?}", ruled(script).await.unwrap_err())
        }

        /// `or` of two relations, `or` of an array, `and` inside `or`, and
        /// chained `where`s, which are `and`: each picks its own projects.
        #[tokio::test]
        async fn or_and_and_combine_relation_conditions() {
            let script = r#"table.where(|t| or(
                t.ref("members").where("user_id", 10).exists(),
                t.ref("followers").where("user_id", 10).exists(),
            ));"#;
            let (either, described) = ruled(script).await.unwrap();
            assert_eq!(either, ["1", "2", "3"], "on a member or a follower row; 4 has neither");
            assert!(described[0].starts_with("(EXISTS"), "{described:?}");
            assert!(described[0].contains(") OR EXISTS"), "{described:?}");

            let array = r#"table.where(|t| or([
                t.ref("members").where("user_id", 20).exists(),
                t.ref("followers").where("user_id", 30).exists(),
                t.ref("members").where("user_id", 99).exists(),
            ]));"#;
            assert_eq!(ids(array).await, ["2", "3", "4"]);

            let nested = r#"table.where(|t| or(
                and(
                    t.ref("members").where("user_id", 10).exists(),
                    t.ref("members").where("user_id", 20).exists(),
                ),
                t.ref("followers").where("user_id", 30).exists(),
            ));"#;
            assert_eq!(ids(nested).await, ["3", "4"]);

            let chained = ids(r#"table
                .where(|t| t.ref("members").where("user_id", 10).exists())
                .where(|t| t.ref("members").where("user_id", 20).exists());"#)
            .await;
            let and = ids(r#"table.where(|t| and(
                t.ref("members").where("user_id", 10).exists(),
                t.ref("members").where("user_id", 20).exists(),
            ));"#)
            .await;
            assert_eq!(chained, ["3"]);
            assert_eq!(chained, and);
        }

        /// A host with every dialect has one `or`; the conditions pick the
        /// dialect.
        #[tokio::test]
        async fn or_in_a_data_script_on_a_host_with_every_dialect() {
            use vantage_vista::rhai::{DataVocab, Terminals, eval_modify_script};
            let db = setup().await;
            let projects = db.vista_factory().from_table(project(db.clone())).unwrap();
            let host = Host::builder(Limits::background())
                .vocab_fn(vantage_sql::rhai_engine::relation::register_relation_vocab)
                .vocab(DataVocab::new(Terminals::Describe))
                .build();
            let script = r#"self.where(|t| or([
                t.ref("followers").where("user_id", 30).exists(),
                t.where("company_id", 1),
            ]))"#;
            let narrowed = eval_modify_script(&host, script, projects).unwrap();
            let mut ids: Vec<String> = narrowed.list_values().await.unwrap().into_keys().collect();
            ids.sort();
            assert_eq!(ids, ["1", "4"]);
        }

        #[tokio::test]
        async fn or_with_a_bool_fails_the_load() {
            let err = load_error(r#"table.where(|t| or(t.ref("members").exists(), true));"#).await;
            assert!(err.contains("or(): argument 2 is a bool, not a condition"), "{err}");
            let err = load_error(r#"table.where(|t| and([t.ref("members").exists(), ()]));"#).await;
            assert!(err.contains("and(): argument 2 is a (), not a condition"), "{err}");
        }

        #[tokio::test]
        async fn empty_or_fails_the_load() {
            let err = load_error(r#"table.where(|t| or([]));"#).await;
            assert!(err.contains("or() needs at least one condition"), "{err}");
            let err = load_error(r#"table.where(|t| and([]));"#).await;
            assert!(err.contains("and() needs at least one condition"), "{err}");
        }

        #[tokio::test]
        async fn relation_where_in_list() {
            let script =
                r#"table.where(|t| t.ref("members").where("user_id", "in", [20, 0]).exists());"#;
            assert_eq!(ids(script).await, ["2", "3"]);
        }

        #[tokio::test]
        async fn relation_where_in_empty_list_matches_nothing() {
            let script = r#"table.where(|t| t.ref("members").where("user_id", "in", []).exists());"#;
            let (ids, described) = ruled(script).await.unwrap();
            assert!(ids.is_empty(), "{ids:?}");
            assert!(described[0].contains("FALSE"), "{described:?}");
            assert!(!described[0].contains(" IN "), "{described:?}");
        }

        #[tokio::test]
        async fn relation_where_in_on_expr_column_uses_the_expression() {
            let script = r#"table.where(|t| t.ref("members").where("user_plus_zero", "in", [20]).exists());"#;
            let (ids, described) = ruled(script).await.unwrap();
            assert_eq!(ids, ["2", "3"]);
            assert!(described[0].contains("(user_id + 0) IN ("), "{described:?}");
        }

        #[tokio::test]
        async fn row_where_inside_or() {
            let script = r#"table.where(|t| or(
                t.where("company_id", "is", null()),
                t.where("company_id", "in", [1]),
                t.where("company_id", 2),
            ));"#;
            assert_eq!(ids(script).await, ["1", "2", "3"]);
            let script = r#"table.where(|t| or(
                t.where("company_id", "in", []),
                t.where("company_id", "is_not", null()),
            ));"#;
            assert_eq!(ids(script).await, ["1", "2", "4"]);
        }

        /// `t.where(a).where(b)` is `and(t.where(a), t.where(b))`: the same
        /// projects, the same SQL. A chain still takes `.or_()`, a single
        /// `t.where` still stands alone, and a chain still goes inside `or`.
        #[tokio::test]
        async fn chained_where_in_a_rule_is_and() {
            let script = r#"table.where(|t|
                t.where("company_id", 1).or_(t.where("id", 2).where("company_id", 2))
            );"#;
            assert_eq!(ids(script).await, ["1", "2"]);

            let chained = ruled(r#"table.where(|t|
                t.where("id", "in", [1, 3]).where("company_id", "is", null())
            );"#)
            .await
            .unwrap();
            let and = ruled(r#"table.where(|t| and(
                t.where("id", "in", [1, 3]),
                t.where("company_id", "is", null()),
            ));"#)
            .await
            .unwrap();
            assert_eq!(chained.0, ["3"]);
            assert_eq!(chained, and);

            assert_eq!(ids(r#"table.where(|t| t.where("company_id", 2));"#).await, ["2"]);
            let script = r#"table.where(|t| or(
                t.where("id", 1).where("company_id", 1),
                t.where("company_id", 3),
            ));"#;
            assert_eq!(ids(script).await, ["1", "4"]);
        }
      }
    };
}
