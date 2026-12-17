//! YAML-vista reference traversal — has_many / has_one chains end-to-end
//! against a live SurrealDB. Demonstrates that many-to-many emerges from
//! chained traversal (bakery → clients → bakery) without any new YAML kind.
//!
//! Each test runs in a fresh randomised database so parallel runs don't
//! collide. Reads `SURREALDB_URL` (defaults to localhost:8000) for the host.

#![cfg(feature = "vista")]

use std::error::Error;
use std::sync::Arc;

use indexmap::IndexMap;
use surreal_client::SurrealConnection;
use uuid::Uuid;
use vantage_dataset::prelude::*;
use vantage_expressions::ExprDataSource;
use vantage_surrealdb::surreal_expr;
use vantage_surrealdb::surrealdb::SurrealDB;
use vantage_surrealdb::vista::{SurrealVistaFactory, SurrealVistaSpec};
use vantage_vista::{ColumnFlag, SortDirection, SpecResolver, VistaFactory};

type TestResult = std::result::Result<(), Box<dyn Error>>;

fn surreal_dsn(database: &str) -> String {
    let base = std::env::var("SURREALDB_URL")
        .unwrap_or_else(|_| "cbor://root:root@localhost:8000/bakery/v2".to_string());
    let (prefix, _) = base.rsplit_once('/').unwrap_or((&base, ""));
    format!("{}/{}", prefix, database)
}

async fn setup() -> (SurrealDB, String, String) {
    let database = format!("vista_refs_{}", Uuid::new_v4().simple());
    let client = SurrealConnection::dsn(surreal_dsn(&database))
        .expect("Invalid SURREALDB_URL DSN")
        .connect()
        .await
        .expect("Failed to connect to SurrealDB");
    let db = SurrealDB::new(client);
    let bakery_table = format!("bakery_{}", Uuid::new_v4().simple());
    let client_table = format!("client_{}", Uuid::new_v4().simple());
    (db, bakery_table, client_table)
}

async fn seed_v2_like(
    db: &SurrealDB,
    bakery_table: &str,
    client_table: &str,
) -> std::result::Result<(), Box<dyn Error>> {
    db.execute(&surreal_expr!(&format!(
        "CREATE {}:hill_valley SET name = 'Hill Valley Bakery'",
        bakery_table
    )))
    .await?;
    db.execute(&surreal_expr!(&format!(
        "CREATE {}:marty SET name = 'Marty McFly', bakery = {}:hill_valley",
        client_table, bakery_table
    )))
    .await?;
    db.execute(&surreal_expr!(&format!(
        "CREATE {}:doc SET name = 'Doc Brown', bakery = {}:hill_valley",
        client_table, bakery_table
    )))
    .await?;
    db.execute(&surreal_expr!(&format!(
        "CREATE {}:biff SET name = 'Biff Tannen', bakery = {}:hill_valley",
        client_table, bakery_table
    )))
    .await?;
    Ok(())
}

fn registry_resolver(
    specs: Vec<(String, SurrealVistaSpec)>,
) -> Arc<dyn SpecResolver<SurrealVistaSpec>> {
    let map: IndexMap<String, SurrealVistaSpec> = specs.into_iter().collect();
    let map = Arc::new(map);
    Arc::new(move |name: &str| map.get(name).cloned())
}

fn build_specs(bakery_table: &str, client_table: &str) -> (SurrealVistaSpec, SurrealVistaSpec) {
    let bakery_yaml = format!(
        r#"
name: bakery
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string, flags: [title] }}
surreal:
  table: {}
references:
  clients:
    table: client
    kind: has_many
    foreign_key: bakery
"#,
        bakery_table
    );
    let client_yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string, flags: [title] }}
  bakery: {{ type: thing }}
surreal:
  table: {}
references:
  bakery:
    table: bakery
    kind: has_one
    foreign_key: bakery
"#,
        client_table
    );
    (
        serde_yaml_ng::from_str(&bakery_yaml).expect("bakery yaml"),
        serde_yaml_ng::from_str(&client_yaml).expect("client yaml"),
    )
}

/// Many-to-many from chained traversal, with no new YAML keyword: client →
/// bakery (has_one) finds Marty's bakery, and bakery → clients (has_many)
/// lists every client of it.
#[tokio::test]
async fn chained_has_one_and_has_many_reach_martys_bakery_and_its_clients() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;
    seed_v2_like(&db, &bakery_table, &client_table).await?;

    let (bakery_spec, client_spec) = build_specs(&bakery_table, &client_table);
    let resolver = registry_resolver(vec![
        ("bakery".into(), bakery_spec),
        ("client".into(), client_spec.clone()),
    ]);
    let factory = SurrealVistaFactory::new(db).with_resolver(resolver);

    let client = factory.build_from_spec(client_spec)?;
    let marty = client.get_value("marty").await?.expect("marty");

    let bakery = client.get_ref("bakery", Some(&marty))?;
    let bakery_rows = bakery.list_values().await?;
    assert_eq!(bakery_rows.len(), 1, "marty belongs to one bakery");
    let (_, bakery_row) = bakery_rows.into_iter().next().unwrap();
    assert_eq!(
        bakery_row.get("name"),
        Some(&ciborium::Value::Text("Hill Valley Bakery".to_string()))
    );

    let clients = bakery.get_ref("clients", Some(&bakery_row))?;
    assert!(clients.is_narrowed(), "the join is recorded on the target");
    let rows = clients.list_values().await?;
    assert_eq!(rows.len(), 3, "hill_valley has 3 clients");
    assert_eq!(
        rows[&format!("{client_table}:marty")]["name"],
        ciborium::Value::Text("Marty McFly".to_string())
    );
    assert_eq!(
        rows[&format!("{client_table}:doc")]["name"],
        ciborium::Value::Text("Doc Brown".to_string())
    );
    assert_eq!(
        rows[&format!("{client_table}:biff")]["name"],
        ciborium::Value::Text("Biff Tannen".to_string())
    );

    Ok(())
}

/// Every driver answers an unknown relation with `unknown_relation`: a
/// not-found error.
#[tokio::test]
async fn unknown_relation_is_not_found() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;
    let (bakery_spec, _) = build_specs(&bakery_table, &client_table);
    let bakery = SurrealVistaFactory::new(db).build_from_spec(bakery_spec)?;

    let err = bakery
        .get_ref("nope", None)
        .map(drop)
        .expect_err("no such relation");
    assert!(err.is_not_found(), "{err:?}");
    Ok(())
}

/// A dotted spec column through a declared relation (`bakery.name`) is an
/// implicit reference: each row carries the related value under the dotted
/// name, and the column is flagged calculated (read-only for consumers).
#[tokio::test]
async fn dotted_spec_column_reads_through_its_relation() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;
    seed_v2_like(&db, &bakery_table, &client_table).await?;

    let (bakery_spec, _) = build_specs(&bakery_table, &client_table);
    let client_yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
  bakery: {{ type: thing, references: bakery }}
  bakery.name: {{ type: string }}
surreal:
  table: {client_table}
"#
    );
    let client_spec: SurrealVistaSpec = serde_yaml_ng::from_str(&client_yaml)?;
    let resolver = registry_resolver(vec![("bakery".into(), bakery_spec)]);
    let clients = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(client_spec)?;

    let column = clients.column("bakery.name").expect("dotted column");
    assert!(column.has_flag(ColumnFlag::Calculated));

    let marty = clients.get_value("marty").await?.expect("marty");
    assert_eq!(
        marty.get("bakery.name"),
        Some(&ciborium::Value::Text("Hill Valley Bakery".to_string()))
    );
    Ok(())
}

/// A dotted column to an `expr:` column of the target fails the build naming
/// it: SurrealDB follows a link to a stored field only, and there is none.
#[tokio::test]
async fn dotted_spec_column_to_a_computed_column_fails_the_build() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;

    let bakery_yaml = format!(
        r#"
name: bakery
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
  label: {{ type: string, expr: 'surreal::expr("string::concat(\"b-\", name)")' }}
surreal:
  table: {bakery_table}
"#
    );
    let client_yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
  bakery: {{ type: thing, references: bakery }}
  bakery.label: {{ type: string }}
surreal:
  table: {client_table}
"#
    );
    let bakery_spec: SurrealVistaSpec = serde_yaml_ng::from_str(&bakery_yaml)?;
    let client_spec: SurrealVistaSpec = serde_yaml_ng::from_str(&client_yaml)?;
    let resolver = registry_resolver(vec![("bakery".into(), bakery_spec)]);
    let err = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(client_spec)
        .map(drop)
        .expect_err("a dotted column to a computed column");
    assert!(
        err.to_string().contains(
            "dotted column `bakery.label`: `label` is a computed column of `bakery`; \
             this backend can't read it through the link"
        ),
        "{err}"
    );
    Ok(())
}

/// A dotted column orders by its projected alias, both ways: a bare
/// `ORDER BY bakery.name` would address a field path and return the rows
/// unsorted.
#[tokio::test]
async fn dotted_spec_column_orders_rows() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;
    seed_v2_like(&db, &bakery_table, &client_table).await?;
    for statement in [
        format!("CREATE {bakery_table}:alpine SET name = 'Alpine Bakery'"),
        format!(
            "CREATE {client_table}:jen SET name = 'Jennifer Parker', bakery = {bakery_table}:alpine"
        ),
    ] {
        db.execute(&surreal_expr!(&statement)).await?;
    }

    let (bakery_spec, _) = build_specs(&bakery_table, &client_table);
    let client_yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
  bakery: {{ type: thing, references: bakery }}
  bakery.name: {{ type: string }}
surreal:
  table: {client_table}
"#
    );
    let resolver = registry_resolver(vec![("bakery".into(), bakery_spec)]);
    let mut clients = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(serde_yaml_ng::from_str(&client_yaml)?)?;
    assert!(
        clients
            .column("bakery.name")
            .is_some_and(|c| c.has_flag(ColumnFlag::Orderable))
    );

    let bakeries = |rows: IndexMap<String, vantage_types::Record<ciborium::Value>>| -> Vec<String> {
        rows.values()
            .filter_map(|r| {
                r.get("bakery.name")
                    .and_then(|v| v.as_text())
                    .map(str::to_owned)
            })
            .collect()
    };
    let (alpine, hill) = ("Alpine Bakery", "Hill Valley Bakery");
    clients.set_order(Some(("bakery.name", SortDirection::Ascending)))?;
    assert_eq!(
        bakeries(clients.list_values().await?),
        [alpine, hill, hill, hill]
    );
    clients.set_order(Some(("bakery.name", SortDirection::Descending)))?;
    assert_eq!(
        bakeries(clients.list_values().await?),
        [hill, hill, hill, alpine]
    );
    Ok(())
}

/// An imported column orders by its alias, so it is `orderable` only when the
/// SELECT projects it: `with_imported_column` on a table restricted by
/// `with_active_columns` adds it outside the projection.
#[test]
fn an_imported_column_outside_the_projection_is_not_orderable() {
    use vantage_surrealdb::AnySurrealType;
    use vantage_table::table::Table;
    use vantage_types::EmptyEntity;

    let db = SurrealDB::new(surreal_client::SurrealMockBuilder::new().build());
    let bakery = |db: SurrealDB| -> Table<SurrealDB, EmptyEntity> {
        Table::new("bakery", db)
            .with_id_column("id")
            .with_column_of::<String>("name")
    };
    let client = |db: SurrealDB| -> Table<SurrealDB, EmptyEntity> {
        Table::new("client", db)
            .with_id_column("id")
            .with_column_of::<String>("name")
            .with_column_of::<AnySurrealType>("bakery")
            .with_one("bakery", "bakery", bakery)
    };
    let factory = SurrealVistaFactory::new(db.clone());
    let orderable = |table: Table<SurrealDB, EmptyEntity>| {
        let vista = factory.from_table(table).expect("vista");
        vista
            .column("bakery.name")
            .expect("imported column")
            .has_flag(ColumnFlag::Orderable)
    };

    let projected = client(db.clone())
        .with_imported_column("bakery.name")
        .expect("import");
    assert!(orderable(projected));
    let outside = client(db)
        .with_active_columns(&["id", "name"])
        .and_then(|t| t.with_imported_column("bakery.name"))
        .expect("import");
    assert!(!orderable(outside));
}

/// A dotted column follows the record link the key holds, so a relation
/// joined by several keys, or by a key on another target column, is refused
/// naming the relation.
#[test]
fn dotted_column_through_a_keyed_relation_is_refused() {
    use vantage_surrealdb::AnySurrealType;
    use vantage_table::table::Table;
    use vantage_types::EmptyEntity;
    use vantage_vista::JoinKey;

    let db = SurrealDB::new(surreal_client::SurrealMockBuilder::new().build());
    let bakery = |db: SurrealDB| -> vantage_core::Result<Table<SurrealDB, EmptyEntity>> {
        Ok(Table::new("bakery", db)
            .with_id_column("id")
            .with_column_of::<String>("code")
            .with_column_of::<String>("name"))
    };
    for keys in [
        vec![
            JoinKey::to_target_id("bakery"),
            JoinKey::new("region", "region"),
        ],
        vec![JoinKey::new("bakery_code", "code")],
    ] {
        let err = Table::<SurrealDB, EmptyEntity>::new("client", db.clone())
            .with_id_column("id")
            .with_column_of::<AnySurrealType>("bakery")
            .with_column_of::<String>("bakery_code")
            .with_column_of::<String>("region")
            .try_with_one_keyed("bakery", &keys, "bakery", bakery)
            .unwrap()
            .with_imported_column("bakery.name")
            .map(drop)
            .expect_err("a keyed relation can't be followed by its link")
            .to_string();
        assert!(err.contains("one key on its target's id"), "{err}");
        assert!(err.contains("`bakery`"), "names the relation: {err}");
    }
}

/// Quicksearch reads every column when none is flagged, but leaves imported
/// reference columns out: text only `bakery.name` holds matches no row.
#[tokio::test]
async fn search_leaves_imported_reference_columns_out() -> TestResult {
    let (db, bakery_table, client_table) = setup().await;
    seed_v2_like(&db, &bakery_table, &client_table).await?;

    let (bakery_spec, _) = build_specs(&bakery_table, &client_table);
    let client_yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
  bakery: {{ type: thing, references: bakery }}
  bakery.name: {{ type: string }}
surreal:
  table: {client_table}
"#
    );
    let resolver = registry_resolver(vec![("bakery".into(), bakery_spec)]);
    let factory = SurrealVistaFactory::new(db).with_resolver(resolver);

    let mut by_import = factory.build_from_spec(serde_yaml_ng::from_str(&client_yaml)?)?;
    by_import.set_search(Some("valley bakery"))?;
    assert!(by_import.list_values().await?.is_empty());

    let mut by_name = factory.build_from_spec(serde_yaml_ng::from_str(&client_yaml)?)?;
    by_name.set_search(Some("marty"))?;
    assert_eq!(by_name.list_values().await?.len(), 1);
    Ok(())
}

/// A dotted column through a relation the spec doesn't declare fails the
/// spec load, not the first fetch.
#[test]
fn dotted_spec_column_through_an_unknown_relation_fails_the_build() {
    let db = SurrealDB::new(surreal_client::SurrealMockBuilder::new().build());
    let spec: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: client
columns:
  id: { type: thing, flags: [id] }
  nope.name: { type: string }
"#,
    )
    .expect("client yaml");
    assert!(SurrealVistaFactory::new(db).build_from_spec(spec).is_err());
}

/// A dotted column back into the same table (an employee's `manager.name`), or
/// a pair of tables reading each other's, builds: the target is built only to
/// look the column up and leaves its own dotted columns out, so the build
/// doesn't recurse until the stack overflows.
#[test]
fn dotted_columns_through_a_self_reference_or_a_cycle_build() {
    let db = SurrealDB::new(surreal_client::SurrealMockBuilder::new().build());
    let spec = |yaml: &str| -> SurrealVistaSpec { serde_yaml_ng::from_str(yaml).expect("yaml") };
    let employee = r#"
name: employee
columns:
  id: { type: thing, flags: [id] }
  name: { type: string }
  manager: { type: thing, references: employee }
  manager.name: { type: string }
"#;
    let resolver = registry_resolver(vec![("employee".into(), spec(employee))]);
    let employees = SurrealVistaFactory::new(db.clone())
        .with_resolver(resolver)
        .build_from_spec(spec(employee))
        .expect("a self-referencing dotted column builds");
    // Imported, not left a plain column: the outer traversal is registered.
    let imported = |vista: &vantage_vista::Vista, name: &str| {
        vista
            .column(name)
            .is_some_and(|c| c.has_flag(ColumnFlag::Calculated))
    };
    assert!(imported(&employees, "manager.name"));

    let customer = r#"
name: customer
columns:
  id: { type: thing, flags: [id] }
  name: { type: string }
  rep: { type: thing, references: rep }
  rep.name: { type: string }
"#;
    let rep = r#"
name: rep
columns:
  id: { type: thing, flags: [id] }
  name: { type: string }
  best: { type: thing, references: customer }
  best.name: { type: string }
"#;
    let resolver = registry_resolver(vec![
        ("customer".into(), spec(customer)),
        ("rep".into(), spec(rep)),
    ]);
    let customers = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(spec(customer))
        .expect("dotted columns in a cycle build");
    assert!(imported(&customers, "rep.name"));
}

#[cfg(feature = "rhai")]
const INVOICE: &str = r#"
name: invoice
columns:
  id: { type: thing, flags: [id] }
  client: { type: thing }
  status: { type: string }
"#;

/// A client with one scripted reference, `due_invoices`, whose build script
/// is `script`.
#[cfg(feature = "rhai")]
fn client_with_script(script: &str) -> SurrealVistaSpec {
    let yaml = format!(
        r#"
name: client
columns:
  id: {{ type: thing, flags: [id] }}
  name: {{ type: string }}
references:
  due_invoices:
    table: invoice
    kind: has_many
    foreign_key: client
    surreal:
      rhai: '{script}'
"#
    );
    serde_yaml_ng::from_str(&yaml).expect("client yaml")
}

#[cfg(feature = "rhai")]
async fn seed_invoices(db: &SurrealDB) -> TestResult {
    for sql in [
        "CREATE client:marty SET name = 'Marty'",
        "CREATE client:doc SET name = 'Doc'",
        "CREATE invoice:i1 SET client = client:marty, status = 'due'",
        "CREATE invoice:i2 SET client = client:marty, status = 'paid'",
        "CREATE invoice:i3 SET client = client:doc, status = 'due'",
    ] {
        db.execute(&surreal_expr!(sql)).await?;
    }
    Ok(())
}

/// The book's reference build script: it lands in the reference's
/// `build_script` and, at traversal time, builds the target from the parent
/// `row` in place of the key match.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn scripted_reference_builds_its_target_from_the_parent_row() -> TestResult {
    let (db, _, _) = setup().await;
    seed_invoices(&db).await?;
    let script = r#"table("invoice").where("client", row.id).where("status", "due")"#;
    let client_spec = client_with_script(script);
    let resolver = registry_resolver(vec![
        ("client".into(), client_spec.clone()),
        ("invoice".into(), serde_yaml_ng::from_str(INVOICE)?),
    ]);
    let clients = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(client_spec)?;

    let reference = clients.reference("due_invoices").expect("reference");
    assert_eq!(reference.build_script.as_deref(), Some(script));

    let marty = clients.get_value("marty").await?.expect("marty");
    let due = clients.get_ref("due_invoices", Some(&marty))?;
    let ids: Vec<String> = due.list_values().await?.into_keys().collect();
    assert_eq!(ids, ["invoice:i1"]);
    Ok(())
}

/// Narrows `client` to Marty and `invoice` to the due ones; other keys pass.
#[cfg(feature = "rhai")]
fn marty_and_due() -> vantage_table::table::TableInjector<SurrealDB> {
    use vantage_surrealdb::types::AnySurrealType;
    use vantage_table::traits::table_source::TableSource;

    Arc::new(|cx, table| {
        let (column, value) = match cx.key {
            "client" => ("name", "Marty"),
            "invoice" => ("status", "due"),
            _ => return Ok(()),
        };
        let condition = table
            .data_source()
            .eq_value_condition(column, AnySurrealType::from(value))?;
        table.add_condition(condition);
        Ok(())
    })
}

#[cfg(feature = "rhai")]
async fn sorted_keys(vista: &vantage_vista::Vista) -> vantage_core::Result<Vec<String>> {
    let mut keys: Vec<String> = vista.list_values().await?.into_keys().collect();
    keys.sort();
    Ok(keys)
}

/// The injector reaches the root, a traversed reference, a scripted
/// reference's `table()`, a `base:` table and a `table()` inside `modify:`.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn injector_condition_applies_to_root_reference_base_and_scripts() -> TestResult {
    let (db, _, _) = setup().await;
    seed_invoices(&db).await?;
    let client_spec: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: client
columns:
  id: { type: thing, flags: [id] }
  name: { type: string }
references:
  invoices:
    table: invoice
    kind: has_many
    foreign_key: client
  scripted:
    table: invoice
    kind: has_many
    foreign_key: client
    surreal:
      rhai: 'table("invoice").where("client", row.id)'
"#,
    )?;
    let base_spec: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: invoice_view
columns: {}
surreal:
  base: invoice
  inherit:
    columns: [id, client, status]
"#,
    )?;
    let modify_spec: SurrealVistaSpec = serde_yaml_ng::from_str(
        r#"
name: client_modified
columns:
  id: { type: thing, flags: [id] }
surreal:
  table: client
  modify: 'table("invoice")'
"#,
    )?;
    let resolver = registry_resolver(vec![
        ("client".into(), client_spec.clone()),
        ("invoice".into(), serde_yaml_ng::from_str(INVOICE)?),
    ]);
    let factory = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .with_injector(marty_and_due());
    let due = ["invoice:i1", "invoice:i3"];

    let clients = factory.build_from_spec(client_spec)?;
    assert_eq!(sorted_keys(&clients).await?, ["client:marty"]);
    assert_eq!(sorted_keys(&clients.get_ref("invoices", None)?).await?, due);
    let marty = clients.get_value("marty").await?.expect("marty");
    let scripted = clients.get_ref("scripted", Some(&marty))?;
    assert_eq!(sorted_keys(&scripted).await?, ["invoice:i1"]);

    assert_eq!(
        sorted_keys(&factory.build_from_spec(base_spec)?).await?,
        due
    );
    assert_eq!(
        sorted_keys(&factory.build_from_spec(modify_spec)?).await?,
        due
    );
    Ok(())
}

#[tokio::test]
async fn capabilities_report_writes_reach_hooks() -> TestResult {
    use vantage_vista::Capability;

    let (db, bakery_table, client_table) = setup().await;
    let (bakery_spec, _) = build_specs(&bakery_table, &client_table);
    let vista = SurrealVistaFactory::new(db).build_from_spec(bakery_spec)?;
    assert!(vista.capabilities().has(Capability::WritesReachHooks));
    Ok(())
}

/// `with_condition` narrows a Vista in hand: on a handle from `table(name)`
/// it throws an error naming the verb.
#[cfg(feature = "rhai")]
#[tokio::test]
async fn with_condition_on_a_table_handle_is_refused_naming_the_verb() -> TestResult {
    let (db, _, _) = setup().await;
    seed_invoices(&db).await?;
    let client_spec =
        client_with_script(r#"table("invoice").with_condition(surreal::ident("status") == "due")"#);
    let resolver = registry_resolver(vec![
        ("client".into(), client_spec.clone()),
        ("invoice".into(), serde_yaml_ng::from_str(INVOICE)?),
    ]);
    let clients = SurrealVistaFactory::new(db)
        .with_resolver(resolver)
        .build_from_spec(client_spec)?;

    let marty = clients.get_value("marty").await?.expect("marty");
    let err = clients
        .get_ref("due_invoices", Some(&marty))
        .map(drop)
        .expect_err("with_condition on table(...) must fail");
    assert!(err.to_string().contains("with_condition"), "{err}");
    Ok(())
}
