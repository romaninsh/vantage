//! Rule scripts over related rows: `table.where(|t| t.ref(rel)….exists())`
//! narrows a memory table to the rows that have (or, with `!`, lack) a
//! matching related row.

use ciborium::Value as CborValue;
use vantage_memory::prelude::*;
use vantage_memory::register_memory_rule_vocab;
use vantage_rhai::{Env, Host, Limits};
use vantage_table::prelude::*;
use vantage_table::rule::{RuleCodec, TableRuleTarget};
use vantage_types::{EmptyEntity, Record};
use vantage_vista::JoinKey;
use vantage_vista::rhai::{RuleHandle, eval_rule_script, register_rule_vocab};

type T = Table<MemoryDB, EmptyEntity>;

const ON_U1: &str = r#"table.where(|t| t.ref("members").where("user_id", "u1").exists());"#;

fn ruled(table: T, script: &str) -> vantage_core::Result<T> {
    let host = Host::builder(Limits::background())
        .vocab_fn(register_rule_vocab)
        .vocab_fn(register_memory_rule_vocab)
        .build();
    let codec = RuleCodec {
        to_cbor: |v: AnyMemoryType| v.value().clone(),
        from_cbor: AnyMemoryType::untyped,
        id_cbor: |id: &String| CborValue::Text(id.clone()),
    };
    let target = TableRuleTarget::new(table, codec);
    let handle = RuleHandle::new(Box::new(target.clone()));
    eval_rule_script(&host, script, Env::new(), &handle)?;
    Ok(target.into_table())
}

fn member(db: MemoryDB) -> T {
    Table::new("member", db)
        .with_id_column("id")
        .with_column_of::<String>("project_id")
        .with_column_of::<String>("user_id")
        .with_column_of::<bool>("active")
}

/// `member` as a build gives it, with its own rule applied.
fn active_member(db: MemoryDB) -> T {
    ruled(member(db), r#"table.where("active", true);"#).unwrap()
}

fn project(db: &MemoryDB, member: fn(MemoryDB) -> T) -> T {
    Table::new("project", db.clone())
        .with_id_column("id")
        .with_many("members", "project_id", member)
}

/// Projects p1, p2 and p3; `members` as (project, user, active).
fn seeded(members: &[(&str, &str, bool)]) -> MemoryDB {
    let db = MemoryDB::new();
    for id in ["p1", "p2", "p3"] {
        db.store().table("project").upsert(id, Record::new());
    }
    for (n, (project, user, active)) in members.iter().enumerate() {
        let row: Record<CborValue> = [
            ("project_id", CborValue::Text(project.to_string())),
            ("user_id", CborValue::Text(user.to_string())),
            ("active", CborValue::Bool(*active)),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        db.store().table("member").upsert(&format!("m{n}"), row);
    }
    db
}

async fn ids(table: &T) -> Vec<String> {
    let rows = table.data_source().list_table_values(table).await.unwrap();
    rows.into_keys().collect()
}

#[tokio::test]
async fn rule_where_relation_exists_narrows() {
    let db = seeded(&[("p1", "u1", true), ("p2", "u2", true)]);
    let mine = ruled(project(&db, member), ON_U1).unwrap();
    assert_eq!(ids(&mine).await, ["p1"]);
}

#[tokio::test]
async fn rule_where_relation_not_exists_narrows() {
    let db = seeded(&[("p1", "u1", true), ("p2", "u2", true)]);
    let script = r#"table.where(|t| !t.ref("members").where("user_id", "u1").exists());"#;
    let others = ruled(project(&db, member), script).unwrap();
    assert_eq!(ids(&others).await, ["p2", "p3"]);
}

/// Read as null, a value the session lacks would let in the rows without a length; left out of a
/// list, it would widen `not_in` and `!…exists()`.
#[tokio::test]
async fn an_empty_value_on_a_duration_is_refused() {
    let db = seeded(&[("p1", "u1", true)]);
    let timed = |db: MemoryDB| member(db).with_column_of::<chrono::TimeDelta>("len");
    let member = |script: &str| ruled(timed(db.clone()), script);
    for script in [
        r#"table.where("len", "");"#,
        r#"table.where("len", "is", "");"#,
        r#"table.where("len", "in", [""]);"#,
        r#"table.where("len", "in", ["", "1h"]);"#,
        r#"table.where("len", "in", [#{}.nosuch]);"#,
        r#"table.where("user_id", "in", [#{}.nosuch]);"#,
    ] {
        let e = member(script).unwrap_err().to_string();
        assert!(e.contains("): the value is empty"), "{script}: {e}");
    }
    let null = member(r#"table.where("len", "is", null());"#).unwrap();
    assert_eq!(ids(&null).await, ["m0"]);

    let related = |script: &str| ruled(project(&db, timed), script);
    for script in [
        r#"table.where(|t| t.ref("members").where("len", "").exists());"#,
        r#"table.where(|t| !t.ref("members").where("len", "in", [""]).exists());"#,
        r#"table.where(|t| t.ref("members").where("len", "not_in", ["", "1h"]).exists());"#,
        r#"table.where(|t| !t.ref("members").where("len", "in", [()]).exists());"#,
    ] {
        let e = format!("{:?}", related(script).unwrap_err());
        assert!(
            e.contains("where(len): the value is empty"),
            "{script}: {e}"
        );
    }
}

/// The related rows are the target's as its own rule leaves them: an
/// inactive membership doesn't count.
#[tokio::test]
async fn rule_where_relation_applies_the_targets_rule() {
    let db = seeded(&[("p1", "u1", false)]);
    let mine = ruled(project(&db, active_member), ON_U1).unwrap();
    assert_eq!(ids(&mine).await, Vec::<String>::new());
    let unruled = ruled(project(&db, member), ON_U1).unwrap();
    assert_eq!(ids(&unruled).await, ["p1"], "without the target's rule");
}

/// Memory has no transactions, so a new row under a relation rule is
/// checked before it's written: one without its member row is refused, as
/// an outside-set refusal, and not stored.
#[tokio::test]
async fn datasource_without_transactions_keeps_the_pre_check() {
    use vantage_dataset::prelude::*;
    let db = seeded(&[]);
    let mine = ruled(project(&db, member), ON_U1).unwrap();
    let err = mine.insert_value("p9", &Record::new()).await.unwrap_err();
    assert!(err.context.contains_key("outside_set"), "{err:?}");
    assert!(db.store().table("project").get("p9").is_none());
}

#[tokio::test]
async fn memory_rule_other_aggregate_is_refused() {
    let db = seeded(&[]);
    let script = r#"table.where(|t| t.ref("members").count() > 1);"#;
    let err = ruled(project(&db, member), script).unwrap_err();
    let err = format!("{err:?}");
    assert!(
        err.contains("memory rules take `exists()` over a relation"),
        "{err}"
    );
}

/// A row rule matches one parent column against the related rows, so a
/// relation joined by several keys is refused naming the relation.
#[tokio::test]
async fn memory_rule_over_a_multi_key_relation_is_refused() {
    let db = seeded(&[]);
    let keys = [
        JoinKey::new("id", "project_id"),
        JoinKey::new("owner_id", "user_id"),
    ];
    let projects = Table::<MemoryDB, EmptyEntity>::new("project", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("owner_id")
        .try_with_many_keyed("members", &keys, "member", |db| Ok(member(db)))
        .unwrap();
    let err = format!("{:?}", ruled(projects, ON_U1).unwrap_err());
    assert!(err.contains("more than one key"), "{err}");
    assert!(err.contains("`members`"), "names the relation: {err}");
}

/// `or()`, `and()` and `t.where(..)` run on SQL only: in a scenario test
/// the rule fails to load, naming what it used, rather than lose a branch.
#[tokio::test]
async fn or_in_a_memory_rule_fails_loudly() {
    let db = seeded(&[]);
    let cases = [
        (
            r#"table.where(|t| or(t.ref("members").exists(), t.ref("members").exists()));"#,
            "or() isn't supported in scenario tests;",
        ),
        (
            r#"table.where(|t| or([t.ref("members").exists()]));"#,
            "or() isn't supported in scenario tests;",
        ),
        (
            r#"table.where(|t| and(t.ref("members").exists(), t.ref("members").exists()));"#,
            "and() isn't supported in scenario tests;",
        ),
        (
            r#"table.where(|t| t.where("id", "p1"));"#,
            "t.where() isn't supported in scenario tests;",
        ),
    ];
    for (script, message) in cases {
        let err = ruled(project(&db, member), script).unwrap_err();
        let err = format!("{err:?}");
        assert!(err.contains(message), "{script}: {err}");
    }
}
