use ciborium::Value as CborValue;
use serde_json::Value;
use vantage_expressions::{Expressive, Order, Selectable};
use vantage_surrealdb::operation::SurrealOperation;
use vantage_surrealdb::{
    field::Field,
    identifier::{Identifier, Parent},
    operation::RefOperation,
    select::SurrealSelect,
    sum::{Fx, Sum},
    surreal_expr,
    surreal_return::SurrealReturn,
    surrealdb::SurrealDB,
    thing::Thing,
};

fn snip(str: &str) -> String {
    str.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("( ", "(")
        .replace(" )", ")")
        .replace("{ ", "{")
        .replace(" }", "}")
}

#[test]
fn query01() {
    let mut select = SurrealSelect::new();

    // Set the source table
    select.add_source("product", None);
    select.add_where_condition(surreal_expr!(
        "bakery = {}",
        (Thing::new("bakery", "hill_valley"))
    ));
    select.add_where_condition(surreal_expr!("is_deleted = {}", false));
    select.add_order_by(surreal_expr!("name"), Order::Asc);

    let result = select.preview();

    assert_eq!(
        result,
        "SELECT * FROM product WHERE bakery = bakery:hill_valley AND is_deleted = false ORDER BY name"
    );

    let mut select = SurrealSelect::new();

    select.add_source(
        Thing::new("bakery", "hill_valley").rref("owns", "product"),
        None,
    );
    select.add_where_condition(surreal_expr!("is_deleted = {}", false));
    select.add_order_by(surreal_expr!("name"), Order::Asc);

    let result2 = select.preview();

    assert_eq!(
        result2,
        "SELECT * FROM (bakery:hill_valley->owns->product) WHERE is_deleted = false ORDER BY name"
    );
}

#[test]
fn query02() {
    let mut select = SurrealSelect::new();

    // First query: SELECT * FROM bakery:hill_valley<-belongs_to<-client order by name
    select.add_source(
        Thing::new("bakery", "hill_valley").lref("belongs_to", "client"),
        None,
    );
    select.add_order_by(surreal_expr!("name"), Order::Asc);

    let result = select.preview();
    assert_eq!(
        result,
        "SELECT * FROM (bakery:hill_valley<-belongs_to<-client) ORDER BY name"
    );

    let mut select = SurrealSelect::new();

    // Second query: SELECT * FROM client WHERE bakery = bakery:hill_valley order by name
    select.add_source("client", None);
    select.add_where_condition(surreal_expr!(
        "bakery = {}",
        (Thing::new("bakery", "hill_valley"))
    ));
    select.add_order_by(surreal_expr!("name"), Order::Asc);

    let result = select.preview();
    assert_eq!(
        result,
        "SELECT * FROM client WHERE bakery = bakery:hill_valley ORDER BY name"
    );
}

#[test]
fn query03() {
    let mut select = SurrealSelect::new();

    select.add_field("name");
    select.add_field("price");
    select.add_expression(Identifier::new("inventory").dot("stock"));

    select.add_source("product", None);
    select.add_where_condition(Field::new("is_deleted").eq(false));

    let result = select.preview();
    assert_eq!(
        result,
        "SELECT name, price, inventory.stock FROM product WHERE is_deleted = false"
    );
}

#[test]
fn query04() {
    let select = SurrealReturn::new(
        Sum::new(
            SurrealSelect::new()
                .with_source("product")
                .with_condition(Field::new("is_deleted").eq(false))
                .only(Field::new("inventory").dot("stock"))
                .expr(),
        )
        .expr()
        .sub(Fx::new(
            "count",
            vec![SurrealSelect::new().with_source("product").expr()],
        )),
    );
    assert_eq!(
        select.preview(),
        "RETURN math::sum(SELECT VALUE inventory.stock FROM product WHERE is_deleted = false) - count(SELECT * FROM product)"
    );
}

#[test]
fn surreal_return_derefs_to_its_expression() {
    let ret = SurrealReturn::new(surreal_expr!("math::sum([1, 2])"));
    let expr: &vantage_surrealdb::Expr = &ret;
    assert_eq!(expr.preview(), "RETURN math::sum([1, 2])");
}

#[test]
fn sniptest() {
    assert_eq!(
        "RETURN math::sum(SELECT VALUE inventory.stock FROM product WHERE is_deleted = false) - count(SELECT * FROM product)",
        snip(
            "RETURN math::sum(
                SELECT VALUE inventory.stock
                FROM product
                WHERE is_deleted = false
            ) - count(SELECT * FROM product)"
        )
    )
}

#[test]
fn query11() {
    let select = SurrealSelect::new()
        .with_order(surreal_expr!("product_name"), Order::Asc)
        .with_condition(surreal_expr!("total_items_ordered > current_inventory"))
        .with_source(
            SurrealSelect::new()
                .with_expression(
                    Identifier::new("name").into(),
                    Some("product_name".to_string()),
                )
                .with_expression(
                    Identifier::new("inventory").dot("stock"),
                    Some("current_inventory".to_string()),
                )
                .with_expression(
                    Sum::new(
                        SurrealSelect::new()
                            .with_value()
                            .with_expression(
                                Sum::new(surreal_expr!(
                                    "lines[WHERE product = $parent.id].quantity"
                                ))
                                .into(),
                                None,
                            )
                            .with_source("order")
                            .with_condition(
                                Identifier::new("lines")
                                    .dot("product")
                                    .contains_(Parent::dot("id")),
                            )
                            .expr(),
                    )
                    .into(),
                    Some("total_items_ordered".to_string()),
                )
                .with_source("product")
                .with_condition(
                    Thing::new("bakery", "hill_valley")
                        .surreal_in(surreal_expr!("").lref("owns", "bakery")),
                )
                .with_condition(Identifier::new("is_deleted").eq(false))
                .expr(),
        );

    assert_eq!(
        select.preview(),
        snip(
            "SELECT * FROM (
    SELECT
        name AS product_name,
        inventory.stock AS current_inventory,
        math::sum(
            SELECT VALUE math::sum(
                lines[WHERE product = $parent.id].quantity
            )
            FROM order
            WHERE lines.product CONTAINS $parent.id
        ) AS total_items_ordered
    FROM product
    WHERE bakery:hill_valley IN <-owns<-bakery
        AND is_deleted = false
) WHERE total_items_ordered > current_inventory
ORDER BY product_name"
        )
    )
}

#[test]
fn test_add_source_accepts_string_and_expression() {
    // Test with string literal directly
    let mut select1 = SurrealSelect::new();
    select1.add_source("users", None);
    let result1 = select1.preview();
    assert_eq!(result1, "SELECT * FROM users");

    // Test with String type
    let table_name = String::from("products");
    let mut select2 = SurrealSelect::new();
    select2.add_source(table_name, None);
    let result2 = select2.preview();
    assert_eq!(result2, "SELECT * FROM products");

    // Test with expression
    let table_expr = "product_table";
    let mut select3 = SurrealSelect::new();
    select3.add_source(table_expr, None);
    let result3 = select3.preview();
    assert_eq!(result3, "SELECT * FROM product_table");
}

#[test]
fn test_subquery_as_source() {
    // Inner: SELECT id FROM users WHERE active = true
    let inner = SurrealSelect::new()
        .from("users")
        .field("id")
        .with_where(surreal_expr!("active = {}", true));

    // Outer: SELECT * FROM (inner)
    let mut outer = SurrealSelect::new();
    outer.add_source(inner.expr(), None);

    assert_eq!(
        outer.preview(),
        "SELECT * FROM (SELECT id FROM users WHERE active = true)"
    );
}

async fn setup_test_db_with_data(mock_data: Value) -> SurrealDB {
    use surreal_client::{Engine, SurrealClient};

    struct MockEngine {
        data: CborValue,
    }

    impl MockEngine {
        fn new(data: Value) -> Self {
            // Convert JSON to CBOR by serializing and deserializing
            let mut buffer = Vec::new();
            ciborium::into_writer(&data, &mut buffer).unwrap();
            let cbor_data = ciborium::from_reader(&buffer[..]).unwrap_or(CborValue::Null);
            Self { data: cbor_data }
        }
    }

    #[async_trait::async_trait]
    impl Engine for MockEngine {
        async fn send_message(
            &mut self,
            _method: &str,
            _params: Value,
        ) -> surreal_client::error::Result<Value> {
            // Convert CBOR to JSON for compatibility
            let mut buffer = Vec::new();
            ciborium::into_writer(&self.data, &mut buffer).unwrap();
            let json_value: Value = ciborium::from_reader(&buffer[..]).unwrap_or_default();
            Ok(json_value)
        }

        async fn send_message_cbor(
            &mut self,
            _method: &str,
            _params: CborValue,
        ) -> surreal_client::error::Result<CborValue> {
            // Wrap in SurrealDB response envelope: [{status: "OK", result: data}]
            let response = CborValue::Array(vec![CborValue::Map(vec![
                (
                    CborValue::Text("status".to_string()),
                    CborValue::Text("OK".to_string()),
                ),
                (CborValue::Text("result".to_string()), self.data.clone()),
            ])]);
            Ok(response)
        }
    }

    let client = SurrealClient::new(
        Box::new(MockEngine::new(mock_data)),
        Some("test".to_string()),
        Some("v1".to_string()),
    );

    SurrealDB::new(client)
}

#[tokio::test]
async fn test_get_rows() {
    let mock_data = serde_json::json!([
        {"name": "John Doe", "email": "john@example.com"},
        {"name": "Jane Smith", "email": "jane@example.com"}
    ]);
    let db = setup_test_db_with_data(mock_data).await;

    // Test SurrealSelect<result::Rows> -> Vec<Map<String, Value>>
    let select = SurrealSelect::new()
        .with_source("users")
        .field("name")
        .field("email");

    // Test the query structure
    assert_eq!(select.preview(), "SELECT name, email FROM users");

    // Test actual execution (with mock data)
    let rows = select.get(&db).await;
    let rows = rows.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].contains_key("name"));
    assert!(rows[0].contains_key("email"));
}

#[tokio::test]
async fn test_get_list() {
    let mock_data = serde_json::json!(["Product A", "Product B"]);
    let db = setup_test_db_with_data(mock_data).await;

    // Test SurrealSelect<result::List> -> Vec<Value>
    let select = SurrealSelect::new()
        .with_source("products")
        .with_condition(Field::new("active").eq(true))
        .only("name");

    assert_eq!(
        select.preview(),
        "SELECT VALUE name FROM products WHERE active = true"
    );

    // Test actual execution
    let values = select.get(&db).await;
    let values = values.unwrap();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].try_get::<String>().unwrap(), "Product A");
    assert_eq!(values[1].try_get::<String>().unwrap(), "Product B");
}

#[tokio::test]
async fn test_single_row() {
    let mock_data = serde_json::json!(
        {"theme": "dark", "language": "en"}
    );
    let db = setup_test_db_with_data(mock_data).await;

    // Test SurrealSelect<result::SingleRow>
    let select = SurrealSelect::new()
        .with_source("settings")
        .field("theme")
        .field("language")
        .only_first_row();

    assert_eq!(
        select.preview(),
        "SELECT theme, language FROM ONLY settings"
    );

    // Test actual execution
    let row = select.get(&db).await;
    let row = row.unwrap();
    assert!(!row.is_empty());
    assert_eq!(
        row.get("theme").unwrap().try_get::<String>().unwrap(),
        "dark"
    );
    assert_eq!(
        row.get("language").unwrap().try_get::<String>().unwrap(),
        "en"
    );
}

#[test]
fn test_type_conversions() {
    // Test Rows -> List conversion
    let rows_query = SurrealSelect::new()
        .with_source("products")
        .with_condition(Field::new("category").eq("electronics"));

    let list_query = rows_query.only("price");
    assert_eq!(
        list_query.preview(),
        "SELECT VALUE price FROM products WHERE category = \"electronics\""
    );

    // Test Rows -> SingleRow conversion
    let rows_query2 = SurrealSelect::new()
        .with_source("users")
        .with_condition(Field::new("email").eq("test@example.com"));

    let single_row_query = rows_query2.only_first_row();
    assert_eq!(
        single_row_query.preview(),
        "SELECT * FROM ONLY users WHERE email = \"test@example.com\""
    );

    // Test SingleRow -> Single conversion
    let single_query = single_row_query.only("id");
    assert_eq!(
        single_query.preview(),
        "SELECT VALUE id FROM ONLY users WHERE email = \"test@example.com\""
    );
}

#[test]
fn test_aggregation_methods() {
    // Test as_sum
    let sum_query = SurrealSelect::new()
        .with_source("orders")
        .with_condition(Field::new("status").eq("completed"))
        .as_sum(Field::new("total"));

    assert_eq!(
        sum_query.preview(),
        "RETURN math::sum(SELECT VALUE total FROM orders WHERE status = \"completed\")"
    );

    // Test as_count
    let count_query = SurrealSelect::new()
        .with_source("products")
        .with_condition(Field::new("active").eq(true))
        .as_count();

    assert_eq!(
        count_query.preview(),
        "RETURN count(SELECT VALUE id FROM products WHERE active = true)"
    );
}

#[test]
fn test_value_select() {
    // Test SELECT VALUE with expression
    let select = SurrealSelect::new()
        .with_source("inventory")
        .with_condition(Field::new("product_id").eq("prod123"))
        .only(surreal_expr!("stock * price"));

    assert_eq!(
        select.preview(),
        "SELECT VALUE stock * price FROM inventory WHERE product_id = \"prod123\""
    );
}

#[tokio::test]
async fn test_single_value() {
    let mock_data = serde_json::json!("John Doe");
    let db = setup_test_db_with_data(mock_data).await;

    // Approach 1: only_first_row() then only_column()
    let name1 = SurrealSelect::new()
        .with_source("users")
        .with_condition(Field::new("id").eq("user123"))
        .only_first_row()
        .only("name")
        .get(&db)
        .await
        .unwrap();

    // Approach 2: only_column() then only_first_row()
    let name2 = SurrealSelect::new()
        .with_source("users")
        .with_condition(Field::new("id").eq("user123"))
        .only("name")
        .only_first_row()
        .get(&db)
        .await
        .unwrap();

    // Both should return the same result
    assert_eq!(name1.try_get::<String>().unwrap(), "John Doe");
    assert_eq!(name2.try_get::<String>().unwrap(), "John Doe");
}

/// A list read moves each `table.sum(c)`-style total into a `LET` before
/// the select, so it is calculated once, not once per row.
#[cfg(feature = "rhai")]
mod totals {
    use std::sync::{Arc, Mutex};

    use surreal_client::{Engine, SurrealClient};
    use vantage_dataset::traits::ReadableValueSet;
    use vantage_rhai::Env;
    use vantage_surrealdb::vista::rhai_source::eval_column_expr;
    use vantage_table::table::Table;
    use vantage_types::EmptyEntity;
    use vantage_vista::FilterOp;

    use super::*;

    /// Keeps the text of each query sent; answers with no rows.
    struct Recorder(Arc<Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl Engine for Recorder {
        async fn send_message(
            &mut self,
            _method: &str,
            _params: Value,
        ) -> surreal_client::error::Result<Value> {
            Ok(serde_json::json!([]))
        }

        async fn send_message_cbor(
            &mut self,
            method: &str,
            params: CborValue,
        ) -> surreal_client::error::Result<CborValue> {
            if let (Some(CborValue::Text(query)), "query") =
                (params.as_array().and_then(|p| p.first()), method)
            {
                self.0.lock().unwrap().push(query.clone());
            }
            Ok(CborValue::Array(vec![CborValue::Map(vec![
                ("status".into(), "OK".into()),
                ("result".into(), CborValue::Array(vec![])),
            ])]))
        }
    }

    /// `fuel_entry` with `litres` and an expression column per script.
    fn fuel(db: SurrealDB, columns: &[(&str, &'static str)]) -> Table<SurrealDB, EmptyEntity> {
        let table = Table::new("fuel_entry", db)
            .with_id_column("id")
            .with_column_of::<f64>("litres");
        columns.iter().fold(table, |table, &(name, script)| {
            table.with_expression(name, move |t| {
                eval_column_expr(script, Some(t.clone()), Env::new()).unwrap()
            })
        })
    }

    type Log = Arc<Mutex<Vec<String>>>;

    /// A database over a [`Recorder`], and its log.
    fn recording() -> (SurrealDB, Log) {
        let log = Log::default();
        let client = SurrealClient::new(
            Box::new(Recorder(log.clone())),
            Some("test".to_string()),
            Some("test".to_string()),
        );
        (SurrealDB::new(client), log)
    }

    fn last(log: &Log) -> String {
        let sent = log.lock().unwrap().last().cloned();
        sent.expect("a query was sent")
    }

    /// The query a list read of `fuel(columns)` sends, and its preview.
    async fn sent(columns: &[(&str, &'static str)]) -> (String, String) {
        let (db, log) = recording();
        let table = fuel(db.clone(), columns);
        table.list_values().await.unwrap();
        let preview = db.vista_factory().from_table(table).unwrap().preview();
        (last(&log), preview.query.unwrap_or_default())
    }

    const SUM: &str = "math::sum((SELECT VALUE (litres) FROM fuel_entry \
                       WHERE (litres) != NONE AND (litres) != NULL))";

    #[tokio::test]
    async fn a_total_is_calculated_once() {
        let (query, preview) = sent(&[("total_litres", r#"table.sum("litres")"#)]).await;
        assert_eq!(
            query,
            format!(
                "{{ LET $set_0 = {SUM}; RETURN (SELECT id, litres, ($set_0) AS total_litres \
                 FROM fuel_entry) }}"
            )
        );
        assert_eq!(preview, query);
    }

    #[tokio::test]
    async fn equal_totals_share_a_let() {
        let script = r#"table.sum("litres")"#;
        let (query, _) = sent(&[("a", script), ("b", script)]).await;
        assert_eq!(
            query,
            format!(
                "{{ LET $set_0 = {SUM}; RETURN (SELECT id, litres, ($set_0) AS a, \
                 ($set_0) AS b FROM fuel_entry) }}"
            )
        );
    }

    #[tokio::test]
    async fn different_totals_get_their_own() {
        let (query, _) = sent(&[
            ("total", r#"table.sum("litres")"#),
            ("most", r#"table.max("litres")"#),
        ])
        .await;
        let max = SUM.replace("math::sum", "array::max");
        assert_eq!(
            query,
            format!(
                "{{ LET $set_0 = {SUM}; LET $set_1 = {max}; RETURN (SELECT id, litres, \
                 ($set_0) AS total, ($set_1) AS most FROM fuel_entry) }}"
            )
        );
    }

    #[tokio::test]
    async fn a_total_inside_an_expression_moves_too() {
        let (query, _) =
            sent(&[("share", r#"table.column("litres") / table.sum("litres")"#)]).await;
        let (lets, select) = query.split_once("RETURN").expect("a block");
        assert_eq!(lets, format!("{{ LET $set_0 = {SUM}; "));
        assert!(select.contains("litres / $set_0"), "{select}");
        assert!(!select.contains("math::sum"), "{select}");
    }

    /// A filter on a total compares its block where it stands: the field is
    /// read from the `LET`, the condition keeps its own copy. The filter is
    /// one of the list's conditions, so the total's rows carry it as well,
    /// its copy inline in the `LET`.
    #[tokio::test]
    async fn a_total_in_a_filter_stays_inline() {
        let (db, log) = recording();
        let table = fuel(db.clone(), &[("total_litres", r#"table.sum("litres")"#)]);
        let vista = db
            .vista_factory()
            .from_table(table)
            .unwrap()
            .with_condition("total_litres", FilterOp::Gt, CborValue::Integer(0.into()))
            .unwrap();
        vista.list_values().await.unwrap();
        let query = last(&log);
        let inline = format!("({{ LET $set = {SUM}; $set }}) > $_arg");
        let (lets, select) = query.split_once("RETURN").expect("a block");
        assert!(lets.starts_with("{ LET $set_0 = math::sum("), "{query}");
        assert!(lets.contains(&inline), "{query}");
        assert!(!lets.contains("$set_1"), "{query}");
        let (fields, filter) = select.split_once(" WHERE ").expect("a filter");
        assert!(fields.contains("($set_0) AS total_litres"), "{query}");
        assert!(filter.starts_with(&inline), "{query}");
    }

    /// Without a total the list read sends the select as it always did.
    #[tokio::test]
    async fn a_list_without_a_total_is_unchanged() {
        let (query, preview) = sent(&[("double", r#"surreal::expr("litres * 2")"#)]).await;
        assert_eq!(
            query,
            "SELECT id, litres, (litres * 2) AS double FROM fuel_entry"
        );
        assert_eq!(preview, query);
    }
}
