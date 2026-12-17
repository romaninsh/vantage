//! The two probes behind set-confined writes, shared by the SQL dialects:
//! whether an id exists anywhere in the table, and whether a row would
//! satisfy the table's conditions. A dialect supplies only how it binds ids
//! and NULL, and how it quotes identifiers — see [`SetWrites`].

use std::future::Future;

use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_expressions::traits::datasource::ExprDataSource;
use vantage_expressions::traits::expressive::ExpressiveEnum;
use vantage_expressions::{Expression, expr_any};
use vantage_table::pagination::Pagination;
use vantage_table::table::Table;
use vantage_table::traits::column_like::ColumnLike as _;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{Entity, Record};
use vantage_vista::{Column as VistaColumn, ColumnFamily, Transaction};

/// The dialect-specific pieces of the set-confined write paths.
pub(crate) trait SetWrites:
    TableSource<Id = String> + ExprDataSource<<Self as TableSource>::Value>
{
    /// The id as bound in a `WHERE <id> = …` lookup.
    fn id_param<E: Entity<Self::Value>>(table: &Table<Self, E>, id: &str) -> Self::Value;

    /// The id as the table stores it — the cell the fits-the-set probe puts
    /// on the row, so `id = 5` conditions compare like for like.
    fn id_cell<E: Entity<Self::Value>>(table: &Table<Self, E>, id: &str) -> Self::Value;

    /// The cell a column the record leaves out reads as in the probe.
    fn null() -> Self::Value;

    /// The probe cell for a column the record leaves out: NULL typed as a
    /// write would type it ([`TableSource::coerce_column_value`]), so the
    /// probe's derived column takes the column's type and an operator
    /// condition on it (`price > 10`) evaluates to NULL ("not in the set")
    /// instead of a type error.
    fn absent<E: Entity<Self::Value>>(
        table: &Table<Self, E>,
        column: &str,
    ) -> Expression<Self::Value> {
        let null = table
            .data_source()
            .coerce_column_value(table, column, Self::null())
            .unwrap_or_else(|_| Self::null());
        expr_any!("{}", null)
    }

    /// The probe cell for `value`, typed as [`absent`](Self::absent) types a
    /// NULL, so a column is bound with the same type whichever row it came
    /// from: a stored timestamp reads back as text, a written one is a
    /// timestamp. A stored value that doesn't fit its column is bound as it
    /// is: it mustn't refuse a patch of another column.
    fn present<E: Entity<Self::Value>>(
        table: &Table<Self, E>,
        column: &str,
        value: &Self::Value,
    ) -> Expression<Self::Value> {
        let typed = table
            .data_source()
            .coerce_column_value(table, column, value.clone())
            .unwrap_or_else(|_| value.clone());
        expr_any!("{}", typed)
    }

    /// `name` quoted as an identifier.
    fn quoted(name: &str) -> Expression<Self::Value>;

    fn condition_expr(condition: &Self::Condition) -> Expression<Self::Value>;

    fn into_cbor(value: Self::Value) -> CborValue;

    /// This datasource running its statements on `tx`.
    fn join_transaction(&self, tx: &Transaction) -> Result<Self>;

    /// The row stored under `id`, whatever the table's conditions: an insert
    /// checked at commit reads its row back before the rows its rule reads
    /// are written.
    fn stored_row<E: Entity<Self::Value>>(
        &self,
        table: &Table<Self, E>,
        id: &str,
    ) -> impl Future<Output = Result<Option<Record<Self::Value>>>> + Send;
}

/// Whether any row of the table has `id`, ignoring its conditions.
pub(crate) async fn id_exists_anywhere<T, E>(db: &T, table: &Table<T, E>, id: &str) -> Result<bool>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let id_field = T::quoted(&table.id_field_name());
    let id_val = T::id_param(table, id);
    let probe: Expression<T::Value> = expr_any!(
        "SELECT 1 AS {} FROM {} WHERE {} = {} LIMIT 1",
        (id_field),
        (T::quoted(table.table_name())),
        (id_target(table)?),
        id_val
    );
    Ok(has_rows::<T>(db.execute(&probe).await?))
}

/// Whether the row stored under `id` satisfies every condition of `table`:
/// `SELECT 1 FROM <table> WHERE <id> = … AND <conditions>`. Run where `db`
/// runs, so inside a transaction it sees that transaction's own writes and
/// no other's uncommitted ones.
pub(crate) async fn row_stored_in_set<T, E>(db: &T, table: &Table<T, E>, id: &str) -> Result<bool>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let conditions: Vec<Expression<T::Value>> = table
        .conditions()
        .map(|c| expr_any!("({})", (T::condition_expr(c))))
        .collect();
    let id_val = T::id_param(table, id);
    let mut clauses = vec![expr_any!("{} = {}", (id_target(table)?), id_val)];
    clauses.extend(conditions);
    let probe: Expression<T::Value> = expr_any!(
        "SELECT 1 AS {} FROM {} WHERE {} LIMIT 1",
        (T::quoted(&table.id_field_name())),
        (T::quoted(table.table_name())),
        (Expression::from_vec(clauses, " AND "))
    );
    Ok(has_rows::<T>(db.execute(&probe).await?))
}

/// Whether a condition of `table` reads related rows through `EXISTS (…)`,
/// as a relation rule's closure does, also inside `or()` / `and()`. A new
/// row can't be checked against such a condition before the rows it reads
/// are written.
pub(crate) fn conditions_read_relations<T, E>(table: &Table<T, E>) -> bool
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    table
        .conditions()
        .any(|c| reads_exists(&T::condition_expr(c)))
}

fn reads_exists<V>(expr: &Expression<V>) -> bool {
    template_has_exists(&expr.template)
        || expr
            .parameters
            .iter()
            .any(|p| matches!(p, ExpressiveEnum::Nested(nested) if reads_exists(nested)))
}

/// `EXISTS` as a word, followed by `(`. Only templates are read, never a
/// bound value.
fn template_has_exists(template: &str) -> bool {
    let upper = template.to_ascii_uppercase();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    upper.match_indices("EXISTS").any(|(at, _)| {
        let starts_word = at == 0 || !word(upper.as_bytes()[at - 1]);
        starts_word && upper[at + "EXISTS".len()..].trim_start().starts_with('(')
    })
}

/// What a by-id `WHERE` compares with the id: the id column, or its
/// expression when the database computes the id from the row.
pub(crate) fn id_target<T, E>(table: &Table<T, E>) -> Result<Expression<T::Value>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    Ok(match table.id_expression()? {
        Some(expr) => expr_any!("({})", (expr)),
        None => T::quoted(&table.id_field_name()),
    })
}

/// `id` as the integer an id expression declared an integer type computes:
/// bound as text it is a type error on Postgres and never equal on SQLite,
/// where an expression has no column affinity to convert it. A table flagged
/// [`Table::with_text_id`] binds text whatever the declared type.
pub(crate) fn integer_expression_id<T, E>(table: &Table<T, E>, id: &str) -> Option<i64>
where
    T: TableSource,
    E: Entity<T::Value>,
{
    let column = table
        .id_field()
        .filter(|_| table.id_is_expression() && !table.id_is_text())?;
    let family = VistaColumn::new(column.name(), column.get_type()).family();
    if family == Some(ColumnFamily::Integer) {
        id.parse().ok()
    } else {
        None
    }
}

/// The one row of the set matching every stored column `record` sets (a
/// NULL as `IS NULL`), with its id: how a table whose id is an expression
/// finds the row an insert wrote, or one already holding the record. `None`
/// when no row matches, or more than one does, so the record doesn't single
/// one out.
pub(crate) async fn find_by_record<T, E>(
    db: &T,
    table: &Table<T, E>,
    record: &Record<T::Value>,
) -> Result<Option<(String, Record<T::Value>)>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let mut matching = table.clone();
    // The caller's page would hide a match or a second one; two rows are
    // enough to tell "one" from "several".
    matching.set_pagination(Some(Pagination::window(0, 2)));
    for (column, value) in record.iter() {
        if !table.columns().contains_key(column) || table.is_calculated_column(column) {
            continue;
        }
        let condition = match T::into_cbor(value.clone()) {
            CborValue::Null => {
                db.expression_condition(expr_any!("{} IS NULL", (T::quoted(column))))?
            }
            _ => db.eq_value_condition(column, value.clone())?,
        };
        matching.add_condition(condition);
    }
    let mut rows = db.list_table_values(&matching).await?.into_iter();
    Ok(match (rows.next(), rows.next()) {
        (Some(row), None) => Some(row),
        _ => None,
    })
}

/// Whether `record` sets every stored column of `table` but the id: only
/// then does a row matching it hold the same record.
pub(crate) fn covers_record<T, E>(table: &Table<T, E>, record: &Record<T::Value>) -> bool
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let id = table.id_field_name();
    table
        .columns()
        .keys()
        .filter(|c| **c != id && !table.is_calculated_column(c))
        .all(|c| record.contains_key(c))
}

/// Whether `row` — the record as it would be stored, id included —
/// satisfies every condition of `table`, evaluated by the database over a
/// one-row [`set_probe`].
pub(crate) async fn row_in_set<T, E>(
    db: &T,
    table: &Table<T, E>,
    row: &Record<T::Value>,
) -> Result<bool>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if table.conditions().next().is_none() {
        return Ok(true);
    }
    let one: Expression<T::Value> = expr_any!("1 AS {}", (T::quoted(&table.id_field_name())));
    let probe = set_probe(table, &[row], one);
    Ok(has_rows::<T>(db.execute(&probe).await?))
}

/// The columns a set probe over `rows` carries: every stored column of the
/// table, then any other key a row sets. [`set_probe`] binds one parameter
/// per column per row.
pub(crate) fn probe_columns<T, E>(table: &Table<T, E>, rows: &[&Record<T::Value>]) -> Vec<String>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let mut names: Vec<String> = table
        .columns()
        .keys()
        .filter(|n| !table.is_calculated_column(n))
        .cloned()
        .collect();
    for row in rows {
        for key in row.keys() {
            if !names.contains(key) {
                names.push(key.clone());
            }
        }
    }
    names
}

/// `SELECT <select> FROM (<rows>) AS <table> WHERE <conditions>`: the rows
/// as a derived table aliased as the table itself (one `SELECT` per row,
/// joined with `UNION ALL`), so plain, table-qualified and subquery
/// conditions read as they do on the real rows. A column a row leaves out
/// reads as [`SetWrites::absent`]. The table must have conditions.
pub(crate) fn set_probe<T, E>(
    table: &Table<T, E>,
    rows: &[&Record<T::Value>],
    select: Expression<T::Value>,
) -> Expression<T::Value>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let names = probe_columns(table, rows);
    let selects: Vec<Expression<T::Value>> = rows
        .iter()
        .map(|row| {
            let fields: Vec<Expression<T::Value>> = names
                .iter()
                .map(|name| {
                    // A NULL cell, as a stored row reads one back untyped, is
                    // typed as an absent one: an untyped NULL makes the
                    // derived column text on Postgres, and `is_template IS
                    // DISTINCT FROM true` then fails as `text = boolean`.
                    let cell: Expression<T::Value> = match row.get(name) {
                        Some(value) if T::into_cbor(value.clone()) != CborValue::Null => {
                            T::present(table, name, value)
                        }
                        _ => T::absent(table, name),
                    };
                    expr_any!("{} AS {}", (cell), (T::quoted(name)))
                })
                .collect();
            expr_any!("SELECT {}", (Expression::from_vec(fields, ", ")))
        })
        .collect();
    let conditions: Vec<Expression<T::Value>> = table
        .conditions()
        .map(|c| expr_any!("({})", (T::condition_expr(c))))
        .collect();
    expr_any!(
        "SELECT {} FROM ({}) AS {} WHERE {}",
        (select),
        (Expression::from_vec(selects, " UNION ALL ")),
        (T::quoted(table.table_name())),
        (Expression::from_vec(conditions, " AND "))
    )
}

/// Whether a query result holds at least one row.
fn has_rows<T: SetWrites>(result: T::Value) -> bool {
    matches!(T::into_cbor(result), CborValue::Array(rows) if !rows.is_empty())
}
