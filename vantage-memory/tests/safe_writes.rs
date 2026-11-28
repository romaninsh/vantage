//! The write contract on memory: typed Table and Vista shell.

use ciborium::Value as CborValue;
use vantage_dataset::contract::{self, Fixture, OpFixture};
use vantage_dataset::prelude::*;
use vantage_memory::typed::operation::MemoryOperation;
use vantage_memory::{AnyMemoryType, MemoryDB, MemoryStore, MemoryVistaFactory};
use vantage_table::table::Table;
use vantage_types::{EmptyEntity, Record};
use vantage_vista::{FilterOp, Vista};

fn text(s: &str) -> CborValue {
    CborValue::Text(s.into())
}

fn seeded() -> MemoryStore {
    let store = MemoryStore::new();
    let t = store.table("item");
    let row = |n: &str, p: &str| -> Record<CborValue> {
        [
            ("name".to_string(), text(n)),
            ("parent".to_string(), text(p)),
        ]
        .into_iter()
        .collect()
    };
    t.insert_as("in1", row("a", "p1")).unwrap();
    t.insert_as("out1", row("b", "p2")).unwrap();
    store
}

fn vista(store: &MemoryStore) -> Vista {
    let table = Table::<MemoryDB, EmptyEntity>::new("item", MemoryDB::from_store(store.clone()))
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<String>("parent")
        .with_column_of::<i64>("price");
    MemoryVistaFactory::new(store.clone())
        .from_table(table)
        .unwrap()
}

macro_rules! vista_check {
    ($name:ident, $check:path) => {
        #[tokio::test]
        async fn $name() {
            let store = seeded();
            let all = vista(&store);
            let mut set = vista(&store);
            set.add_condition("parent", FilterOp::Eq, text("p1"))
                .unwrap();
            $check(&Fixture {
                all: &all,
                set: &set,
                id: |s| s.to_string(),
                text,
                detects_outside: true,
            })
            .await;
        }
    };
}

vista_check!(vista_delete_is_confined, contract::check_delete);
vista_check!(vista_insert_is_confined, contract::check_insert);
vista_check!(vista_patch_is_confined, contract::check_patch);
vista_check!(vista_replace_is_confined, contract::check_replace);
vista_check!(vista_delete_all_is_confined, contract::check_delete_all);

macro_rules! typed_check {
    ($name:ident, $check:path) => {
        #[tokio::test]
        async fn $name() {
            let db = MemoryDB::from_store(seeded());
            let all = Table::<MemoryDB, EmptyEntity>::new("item", db)
                .with_id_column("id")
                .with_column_of::<String>("name")
                .with_column_of::<String>("parent");
            let set = all.clone().with_condition(all["parent"].eq("p1"));
            $check(&Fixture {
                all: &all,
                set: &set,
                id: |s| s.to_string(),
                text: |s| AnyMemoryType::from(s),
                detects_outside: true,
            })
            .await;
        }
    };
}

typed_check!(typed_delete_is_confined, contract::check_delete);
typed_check!(typed_insert_is_confined, contract::check_insert);
typed_check!(typed_patch_is_confined, contract::check_patch);
typed_check!(typed_replace_is_confined, contract::check_replace);

#[tokio::test]
async fn typed_list_condition_keeps_writes_in_the_list() {
    use vantage_table::prelude::TableSource;
    let db = MemoryDB::from_store(seeded());
    let all = Table::<MemoryDB, EmptyEntity>::new("item", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<String>("parent");
    let listed = db
        .in_values_condition(
            "parent",
            vec![AnyMemoryType::from("p1"), AnyMemoryType::from("p3")],
        )
        .unwrap();
    let set = all.clone().with_condition(listed);
    contract::check_list_condition(&Fixture {
        all: &all,
        set: &set,
        id: |s| s.to_string(),
        text: |s| AnyMemoryType::from(s),
        detects_outside: true,
    })
    .await;
}

#[tokio::test]
async fn vista_operator_condition_keeps_rows_in_set() {
    let store = MemoryStore::new();
    let t = store.table("item");
    let row = |n: i64| -> Record<CborValue> {
        [("price".to_string(), CborValue::Integer(n.into()))]
            .into_iter()
            .collect()
    };
    t.insert_as("cheap", row(5)).unwrap();
    t.insert_as("dear", row(20)).unwrap();
    let all = vista(&store);
    let mut set = vista(&store);
    set.add_condition("price", FilterOp::Gt, CborValue::Integer(10.into()))
        .unwrap();
    contract::check_operator_condition(&OpFixture {
        all: &all,
        set: &set,
        id: |s| s.to_string(),
        text,
        int: |n| CborValue::Integer(n.into()),
    })
    .await;
}

#[tokio::test]
async fn typed_insert_return_id_misfit_is_conflict_without_empty_id() {
    use vantage_table::prelude::TableSource;

    let db = MemoryDB::from_store(seeded());
    let all = Table::<MemoryDB, EmptyEntity>::new("item", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<String>("parent");
    let set = all.clone().with_condition(all["parent"].eq("p1"));
    let record: Record<AnyMemoryType> = [("parent".to_string(), AnyMemoryType::from("p2"))]
        .into_iter()
        .collect();

    let err = db
        .insert_table_return_id_value(&set, &record)
        .await
        .unwrap_err();
    assert!(err.is_conflict(), "{err}");
    assert!(!err.to_string().contains("id: \"\""), "{err}");
}

/// The `outside_set` context of the first error in `err`'s source chain that
/// carries one, unquoted.
fn outside_set(err: &vantage_core::VantageError) -> Option<String> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = current {
        if let Some(value) = e
            .downcast_ref::<vantage_core::VantageError>()
            .and_then(|v| v.context.get("outside_set"))
        {
            return Some(value.trim_matches('"').to_string());
        }
        current = e.source();
    }
    None
}

#[tokio::test]
async fn outside_set_errors_carry_the_marker() {
    use vantage_table::prelude::TableSource;

    let db = MemoryDB::from_store(seeded());
    let all = Table::<MemoryDB, EmptyEntity>::new("item", db.clone())
        .with_id_column("id")
        .with_column_of::<String>("name")
        .with_column_of::<String>("parent");
    let set = all.clone().with_condition(all["parent"].eq("p1"));
    let outside: Record<AnyMemoryType> = [
        ("name".to_string(), AnyMemoryType::from("z")),
        ("parent".to_string(), AnyMemoryType::from("p2")),
    ]
    .into_iter()
    .collect();
    let rename: Record<AnyMemoryType> = [("name".to_string(), AnyMemoryType::from("z"))]
        .into_iter()
        .collect();

    let errors = [
        (
            "generated id outside",
            db.insert_table_return_id_value(&set, &outside)
                .await
                .map(drop),
        ),
        (
            "insert outside",
            set.insert_value("new1", &outside).await.map(drop),
        ),
        (
            "replace of a row outside",
            set.replace_value("out1", &rename).await.map(drop),
        ),
        (
            "patch of a row outside",
            set.patch_value("out1", &rename).await.map(drop),
        ),
        (
            "patch that moves the row out",
            set.patch_value("in1", &outside).await.map(drop),
        ),
    ];
    for (what, result) in errors {
        let err = result.expect_err(what);
        assert_eq!(outside_set(&err).as_deref(), Some("item"), "{what}: {err}");
    }
}

/// A set narrowed on a path into a map takes only rows that hold the value
/// there, and stores no flat `"origin.country"` cell.
#[tokio::test]
async fn vista_dotted_set_confines_inserts() {
    let store = MemoryStore::new();
    let table = Table::<MemoryDB, EmptyEntity>::new("item", MemoryDB::from_store(store.clone()))
        .with_id_column("id")
        .with_column_of::<AnyMemoryType>("origin");
    let set = MemoryVistaFactory::new(store.clone())
        .from_table(table)
        .unwrap()
        .with_condition("origin.country", FilterOp::Eq, text("India"))
        .unwrap();
    let origin = |country: &str| -> Record<CborValue> {
        let map = CborValue::Map(vec![(text("country"), text(country))]);
        [("origin".to_string(), map)].into_iter().collect()
    };

    let err = set.insert_value("k", &origin("Kenya")).await.unwrap_err();
    assert!(err.is_conflict(), "{err}");
    let err = set.insert_value("e", &Record::new()).await.unwrap_err();
    assert!(err.is_conflict(), "{err}");

    let stored = set
        .insert_value("i", &origin("India"))
        .await
        .unwrap()
        .into_record()
        .unwrap();
    assert_eq!(stored["origin"], origin("India")["origin"]);
    assert!(!stored.contains_key("origin.country"), "{stored:?}");
    let row = store.table("item").get("i").unwrap();
    assert!(!row.contains_key("origin.country"), "{row:?}");
}

#[tokio::test]
async fn native_import_never_overwrites() {
    let store = seeded();
    let all = vista(&store);
    let rows: indexmap::IndexMap<String, Record<CborValue>> = [
        (
            "in1".to_string(),
            [("name".to_string(), text("z"))].into_iter().collect(),
        ),
        (
            "new".to_string(),
            [("name".to_string(), text("n"))].into_iter().collect(),
        ),
    ]
    .into_iter()
    .collect();
    assert_eq!(all.import_values(&rows).await.unwrap(), 1);
    assert_eq!(
        all.get_value("in1").await.unwrap().unwrap()["name"],
        text("a"),
        "import must not overwrite"
    );
}
