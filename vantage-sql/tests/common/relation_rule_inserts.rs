//! Inserts under a relation rule are checked against the stored row after
//! the write: at commit inside a transaction (an action's atomic block), so
//! link rows written later in the same block count, and in the insert's own
//! transaction outside one. A refusal rolls every write back and carries
//! `outside_set`. Rules without a relation, and patches, keep the check
//! before the write.
//!
//! The invoking module defines `async fn connect()`, `TEXT`, `AUTO_ID` (an
//! id column the database fills) and `fn insert_ignore(table, values)`. The
//! `ri_*` tables are shared by every test; each test owns its ids and clears
//! them first, so a rerun on a kept database starts clean.

macro_rules! relation_rule_inserts_tests {
    ($db:ty, $value:ty, $register:path) => {
        relation_rule_inserts_tests!(@tests $db, $value, $register);
    };
    ($db:ty, $value:ty, $register:path, concurrent) => {
        relation_rule_inserts_tests!(@tests $db, $value, $register);

        #[cfg(all(feature = "vista", feature = "rhai"))]
        mod relation_rule_inserts_concurrent {
            use super::relation_rule_inserts::*;

            /// Another connection's uncommitted link isn't seen by the
            /// check: the task is refused.
            #[tokio::test]
            async fn uncommitted_link_of_another_transaction_does_not_count() {
                let db = setup(&[3001]).await;
                let other = Transaction::new();
                assignee(db.in_transaction(&other).unwrap())
                    .insert_value("3001", &link(3001, 10))
                    .await
                    .unwrap();

                let tx = Transaction::new();
                let tasks = ruled_tasks(db.clone()).with_data_source(db.in_transaction(&tx).unwrap());
                tasks.insert_value("3001", &task("secret")).await.unwrap();
                let err = tx.commit().await.unwrap_err();
                other.rollback().await.unwrap();
                assert!(err.context.contains_key("outside_set"), "{err:?}");
                assert!(stored(&db, "ri_task", "3001").await.is_none());
            }
        }
    };
    (@tests $db:ty, $value:ty, $register:path) => {
      #[cfg(all(feature = "vista", feature = "rhai"))]
      pub(crate) mod relation_rule_inserts {
        pub(crate) use super::*;
        pub(crate) use ciborium::Value as CborValue;
        pub(crate) use vantage_dataset::prelude::*;
        pub(crate) use vantage_rhai::{Env, Host, Limits};
        pub(crate) use vantage_table::rule::{RuleCodec, TableRuleTarget};
        pub(crate) use vantage_types::Record;
        pub(crate) use vantage_vista::Transaction;
        pub(crate) use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

        pub(crate) type T = Table<$db, EmptyEntity>;

        /// On an assignee row of user 10, or named `public`.
        const RULE: &str = r#"table.where(|t| or(
            t.ref("assignees").where("user_id", 10).exists(),
            t.where("name", "public"),
        ));"#;

        /// The tables, with the rows of `ids` (tasks and links alike) gone.
        pub(crate) async fn setup(ids: &[i64]) -> $db {
            let db = connect().await;
            let tables = [
                format!("ri_task (id {AUTO_ID}, name {TEXT})"),
                "ri_task_user (id INTEGER PRIMARY KEY, task_id INTEGER, user_id INTEGER)"
                    .to_string(),
            ];
            let mut statements: Vec<String> = tables
                .iter()
                .map(|t| format!("CREATE TABLE IF NOT EXISTS {t}"))
                .collect();
            for id in ids {
                statements.push(format!("DELETE FROM ri_task_user WHERE id = {id} OR task_id = {id}"));
                statements.push(format!("DELETE FROM ri_task WHERE id = {id}"));
            }
            for sql in statements {
                run(&db, &sql).await;
            }
            db
        }

        /// `sql` on the pool, once more when the first try fails (another
        /// test creating the same table at once).
        pub(crate) async fn run(db: &$db, sql: &str) {
            let once = || sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(db.pool());
            if once().await.is_err() {
                once().await.unwrap();
            }
        }

        pub(crate) fn tasks(db: $db) -> T {
            Table::new("ri_task", db)
                .with_id_column("id")
                .with_column_of::<String>("name")
                .with_many("assignees", "task_id", assignee)
        }

        pub(crate) fn assignee(db: $db) -> T {
            Table::new("ri_task_user", db)
                .with_id_column("id")
                .with_column_of::<i64>("task_id")
                .with_column_of::<i64>("user_id")
        }

        fn ruled(table: T, script: &str) -> T {
            let host = Host::builder(Limits::background())
                .vocab_fn(register_rule_vocab)
                .vocab_fn($register)
                .build();
            let codec = RuleCodec::<$db> {
                to_cbor: |v: $value| v.into_value(),
                from_cbor: <$value>::untyped,
                id_cbor: |id: &String| CborValue::Text(id.clone()),
            };
            let target = TableRuleTarget::new(table, codec);
            let handle = RuleHandle::new(Box::new(target.clone()));
            eval_rule_script(&host, script, Env::new(), &handle).unwrap();
            target.into_table()
        }

        pub(crate) fn ruled_tasks(db: $db) -> T {
            ruled(tasks(db), RULE)
        }

        pub(crate) fn task(name: &str) -> Record<$value> {
            [("name".to_string(), <$value>::from(name))].into_iter().collect()
        }

        pub(crate) fn link(task_id: i64, user_id: i64) -> Record<$value> {
            [
                ("task_id".to_string(), <$value>::from(task_id)),
                ("user_id".to_string(), <$value>::from(user_id)),
            ]
            .into_iter()
            .collect()
        }

        /// The row of `table` under `id`, read with no rule.
        pub(crate) async fn stored(db: &$db, table: &str, id: &str) -> Option<Record<$value>> {
            Table::<$db, EmptyEntity>::new(table, db.clone())
                .with_id_column("id")
                .get_value(id)
                .await
                .unwrap()
        }

        /// A task written before its assignee link in one block is in the
        /// set at commit: the check sees the block's own link.
        #[tokio::test]
        async fn task_and_its_assignee_in_one_block_pass() {
            let db = setup(&[1001]).await;
            let tx = Transaction::new();
            let in_tx = db.in_transaction(&tx).unwrap();
            let tasks = ruled_tasks(db.clone()).with_data_source(in_tx.clone());
            let written = tasks.insert_value("1001", &task("secret")).await.unwrap();
            assert!(matches!(written, vantage_dataset::Inserted::Created(_)), "{written:?}");
            assignee(in_tx).insert_value("1001", &link(1001, 10)).await.unwrap();
            tx.commit().await.unwrap();
            assert!(ruled_tasks(db).get_value("1001").await.unwrap().is_some());
        }

        /// Through a Vista, with the id the database gives: the new row is
        /// read back before its link exists.
        #[tokio::test]
        async fn generated_id_task_in_a_block_passes_with_its_link() {
            let db = setup(&[]).await;
            run(&db, "DELETE FROM ri_task_user WHERE task_id IN \
                      (SELECT id FROM ri_task WHERE name = 'generated')").await;
            run(&db, "DELETE FROM ri_task WHERE name = 'generated'").await;
            let vista = db.vista_factory().from_table(ruled_tasks(db.clone())).unwrap();
            let tx = Transaction::new();
            let name = CborValue::Text("generated".into());
            let id = tx
                .wrap(&vista)
                .insert_return_id_value(&[("name".to_string(), name)].into_iter().collect())
                .await
                .unwrap();
            let task_id: i64 = id.parse().unwrap();
            let in_tx = db.in_transaction(&tx).unwrap();
            assignee(in_tx).insert_value(&id, &link(task_id, 10)).await.unwrap();
            tx.commit().await.unwrap();
            assert!(ruled_tasks(db).get_value(&id).await.unwrap().is_some());
        }

        #[tokio::test]
        async fn task_without_its_link_is_refused_at_block_end_and_nothing_is_written() {
            let db = setup(&[1002, 1003]).await;
            let tx = Transaction::new();
            let in_tx = db.in_transaction(&tx).unwrap();
            let tasks = ruled_tasks(db.clone()).with_data_source(in_tx.clone());
            tasks.insert_value("1002", &task("secret")).await.unwrap();
            // Another task's link, written by the same block.
            assignee(in_tx).insert_value("1003", &link(1003, 10)).await.unwrap();
            let err = tx.commit().await.unwrap_err();
            assert!(err.to_string().contains("record does not belong to this set"), "{err}");
            assert!(stored(&db, "ri_task", "1002").await.is_none());
            assert!(stored(&db, "ri_task_user", "1003").await.is_none());
        }

        #[tokio::test]
        async fn refusal_is_marked_outside_set() {
            let db = setup(&[1004]).await;
            let tx = Transaction::new();
            let tasks = ruled_tasks(db.clone()).with_data_source(db.in_transaction(&tx).unwrap());
            tasks.insert_value("1004", &task("secret")).await.unwrap();
            let err = tx.commit().await.unwrap_err();
            assert!(err.is_conflict(), "{err:?}");
            assert_eq!(
                err.context.get("outside_set").map(String::as_str),
                Some("\"ri_task\""),
                "{err:?}"
            );
        }

        /// Outside a transaction the insert runs in its own: a row that
        /// doesn't fit is rolled back, one that fits stays.
        #[tokio::test]
        async fn insert_outside_an_action_is_rolled_back_when_it_does_not_fit() {
            let db = setup(&[1005, 1006]).await;
            let tasks = ruled_tasks(db.clone());
            let err = tasks.insert_value("1005", &task("secret")).await.unwrap_err();
            assert!(err.context.contains_key("outside_set"), "{err:?}");
            assert!(stored(&db, "ri_task", "1005").await.is_none());

            let fits = tasks.insert_value("1006", &task("public")).await.unwrap();
            assert!(matches!(fits, vantage_dataset::Inserted::Created(_)), "{fits:?}");
            assert!(stored(&db, "ri_task", "1006").await.is_some());
        }

        /// A rule with no relation refuses at the insert, before commit.
        #[tokio::test]
        async fn rule_without_a_relation_keeps_the_pre_check() {
            let db = setup(&[1007]).await;
            let tx = Transaction::new();
            let public = ruled(tasks(db.clone()), r#"table.where("name", "public");"#)
                .with_data_source(db.in_transaction(&tx).unwrap());
            let err = public.insert_value("1007", &task("secret")).await.unwrap_err();
            assert!(err.context.contains_key("outside_set"), "{err:?}");
            tx.rollback().await.unwrap();
        }

        /// A patch under a relation rule is checked before the write, as
        /// before: inside a block it's refused at the patch, not at commit.
        #[tokio::test]
        async fn patch_under_a_relation_rule_keeps_the_pre_check() {
            let db = setup(&[1008]).await;
            ruled_tasks(db.clone()).insert_value("1008", &task("public")).await.unwrap();
            let tx = Transaction::new();
            let tasks = ruled_tasks(db.clone()).with_data_source(db.in_transaction(&tx).unwrap());
            let err = tasks.patch_value("1008", &task("secret")).await.unwrap_err();
            assert!(err.context.contains_key("outside_set"), "{err:?}");
            tx.rollback().await.unwrap();
        }
      }
    };
}
