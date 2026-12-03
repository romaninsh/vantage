//! Write-path steps shared by the SQL dialects' `TableSource` impls: the
//! checks that confine a by-id write to the table's conditions, and the
//! errors they raise.

use std::fmt::Debug;
use std::future::Future;

use vantage_core::{Result, VantageError, error};
use vantage_dataset::Inserted;
use vantage_table::table::Table;
use vantage_table::traits::table_source::TableSource;
use vantage_types::{EmptyEntity, Entity, Record};
use vantage_vista::Transaction;

#[cfg(any(feature = "sqlite", feature = "postgres"))]
use vantage_expressions::{Expression, Expressive, expr_any};

#[cfg(any(feature = "sqlite", feature = "postgres"))]
use crate::primitives::identifier::{Identifier, ident};
use crate::set_writes::{
    SetWrites, conditions_read_relations, covers_record, find_by_record, id_exists_anywhere,
    row_in_set, row_stored_in_set,
};

/// Checks before an insert of `id`. `Some(row)` when the set already holds
/// `id`: the insert is a no-op that reports the stored row as `Existed`. On a conditioned
/// table, an id held by a row outside the set, or a record that would not
/// belong to the set, is a Conflict; the latter waits for the commit when
/// `check` says so.
pub(crate) async fn guard_insert<T, E>(
    db: &T,
    table: &Table<T, E>,
    id: &T::Id,
    record: &Record<T::Value>,
    check: &InsertCheck,
) -> Result<Option<Record<T::Value>>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if let Some(existing) = db.get_table_value(table, id).await? {
        return Ok(Some(existing));
    }
    if table.conditions().next().is_some() {
        if id_exists_anywhere(db, table, id).await? {
            return Err(held_outside(table, id));
        }
        if !check.at_commit() {
            require_fits(db, table, id, record).await?;
        }
    }
    Ok(None)
}

/// When an insert is checked against the table's conditions, decided once
/// per insert.
pub(crate) enum InsertCheck {
    /// Before the write, against the record.
    Before,
    /// At the commit of this transaction, against the stored row: the
    /// conditions read related rows ([`conditions_read_relations`]), which
    /// may be written after the new one.
    AtCommit(Transaction),
    /// As `AtCommit`, but `db` isn't in a transaction: the insert runs in
    /// one of its own ([`in_own_transaction`]), checked right after the
    /// write and rolled back if it doesn't fit.
    OwnTransaction,
}

impl InsertCheck {
    pub(crate) fn of<T, E>(db: &T, table: &Table<T, E>) -> Self
    where
        T: SetWrites,
        E: Entity<T::Value>,
    {
        if !conditions_read_relations(table) {
            return Self::Before;
        }
        match db.transaction() {
            Some(tx) => Self::AtCommit(tx),
            None => Self::OwnTransaction,
        }
    }

    pub(crate) fn at_commit(&self) -> bool {
        matches!(self, Self::AtCommit(_))
    }

    pub(crate) fn own_transaction(&self) -> bool {
        matches!(self, Self::OwnTransaction)
    }
}

/// `write` on `db` in a new transaction, committed on `Ok` (which runs the
/// checks it queued) and rolled back on `Err`.
pub(crate) async fn in_own_transaction<T, E, R, F, Fut>(
    db: &T,
    table: &Table<T, E>,
    write: F,
) -> Result<R>
where
    T: SetWrites,
    E: Entity<T::Value>,
    F: FnOnce(T, Table<T, E>) -> Fut,
    Fut: Future<Output = Result<R>>,
{
    let tx = Transaction::new();
    let joined = db.join_transaction(&tx)?;
    let table = table.with_data_source(joined.clone());
    match write(joined, table).await {
        Ok(out) => {
            tx.commit().await?;
            Ok(out)
        }
        Err(err) => {
            tx.rollback().await?;
            Err(err)
        }
    }
}

/// `result` of reading back the id of a row an insert may have written,
/// checked at commit. Without an id the row can't be checked, so a failure
/// queues a refusal: the transaction can't commit the row even when the
/// caller catches the error and carries on.
pub(crate) fn unless_unchecked<R>(
    check: &InsertCheck,
    table: &str,
    result: Result<R>,
) -> Result<R> {
    if let (Err(err), InsertCheck::AtCommit(tx)) = (&result, check) {
        let refusal = error!(
            format!("a row written into `{table}` couldn't be checked against its rule: {err}"),
            table = table
        )
        .mark_conflict();
        tx.defer_check(Box::pin(async move { Err(refusal) }));
    }
    result
}

/// After an insert of `id` checked at commit: queue the check that the
/// stored row is in the set. A refusal is [`not_in_set`].
pub(crate) fn check_at_commit<T, E>(check: &InsertCheck, db: &T, table: &Table<T, E>, id: &str)
where
    T: SetWrites + 'static,
    E: Entity<T::Value>,
{
    let InsertCheck::AtCommit(tx) = check else {
        return;
    };
    let (db, id) = (db.clone(), id.to_string());
    let table = table.clone().into_entity::<EmptyEntity>();
    tx.defer_check(Box::pin(async move {
        if row_stored_in_set(&db, &table, &id).await? {
            Ok(())
        } else {
            Err(not_in_set(&table, &id))
        }
    }));
}

/// The row an insert of `id` wrote, read back: through the set, or past it
/// when the row is checked at commit and its related rows may not be there
/// yet.
pub(crate) async fn read_inserted<T, E>(
    check: &InsertCheck,
    db: &T,
    table: &Table<T, E>,
    id: &str,
) -> Result<Option<Record<T::Value>>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if check.at_commit() {
        db.stored_row(table, id).await
    } else {
        db.get_table_value(table, &id.to_string()).await
    }
}

/// Settle a failed insert of `id`. Another writer may have taken the id
/// between [`guard_insert`] and the INSERT, or the INSERT landed and only the
/// reply was lost: a row now in the set is reported by [`landed`], a row
/// outside it is a Conflict, anything else is `err`.
pub(crate) async fn settle_failed_insert<T, E>(
    db: &T,
    table: &Table<T, E>,
    id: &T::Id,
    err: VantageError,
) -> Result<Inserted<T::Value>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if let Some(stored) = db.get_table_value(table, id).await? {
        return Ok(landed(&err, stored));
    }
    if id_exists_anywhere(db, table, id).await? {
        return Err(held_outside(table, id));
    }
    Err(err)
}

/// Before an insert into a table whose id is an expression: the row already
/// holding `record`, reported as `Existed`. Only a record that sets every
/// stored column is looked up, so a partial one can't match another row. On
/// PostgreSQL this keeps a known duplicate from failing the statement, which
/// would abort an open transaction.
pub(crate) async fn existing_by_record<T, E>(
    db: &T,
    table: &Table<T, E>,
    record: &Record<T::Value>,
) -> Result<Option<(String, Inserted<T::Value>)>>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if !covers_record(table, record) {
        return Ok(None);
    }
    Ok(find_by_record(db, table, record)
        .await?
        .map(|(id, stored)| (id, Inserted::Existed(stored))))
}

/// Settle a failed insert into a table whose id is an expression. Only a
/// duplicate key (another writer's row) or a lost reply (this call's row)
/// can have left the record stored; then the one row in the set matching it
/// is reported by [`landed`] with its computed id. Any other failure, a
/// statement that never reached the database (no pooled connection: still
/// Unavailable, so it is retried), or no single matching row, is `err`.
pub(crate) async fn settle_failed_derived_insert<T, E>(
    db: &T,
    table: &Table<T, E>,
    record: &Record<T::Value>,
    err: VantageError,
) -> Result<(String, Inserted<T::Value>)>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if crate::sql_exec::was_not_sent(&err)
        || !(err.is_unavailable() || crate::sql_exec::is_unique_violation(&err))
    {
        return Err(err);
    }
    match find_by_record(db, table, record).await? {
        Some((id, stored)) => Ok((id, landed(&err, stored))),
        None => Err(err),
    }
}

/// An insert into a table whose id is an expression, where the expression
/// came back NULL: a column it reads is NULL, so the row has no id.
pub(crate) fn null_derived_id<T, E>(table: &Table<T, E>) -> VantageError
where
    T: TableSource,
    E: Entity<T::Value>,
{
    error!(
        format!(
            "insert into `{}` returned a NULL id: a column its id expression reads is NULL, \
             or the record doesn't single out the row it wrote",
            table.table_name()
        ),
        table = table.table_name()
    )
}

/// The outcome of a failed INSERT whose row is in the set afterwards. A
/// transport failure means this call's write landed and only the reply was
/// lost: `Created`, so hooks and audit still run. Any other failure (a unique
/// violation) means another writer's row: `Existed`.
fn landed<V>(err: &VantageError, stored: Record<V>) -> Inserted<V> {
    if err.is_unavailable() {
        Inserted::Created(stored)
    } else {
        Inserted::Existed(stored)
    }
}

/// Checks before a replace of `id` on a conditioned table: an id held only
/// outside the set, or a record that would not belong to it, is a Conflict.
pub(crate) async fn guard_replace<T, E>(
    db: &T,
    table: &Table<T, E>,
    id: &T::Id,
    record: &Record<T::Value>,
) -> Result<()>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if table.conditions().next().is_none() {
        return Ok(());
    }
    let in_set = db.get_table_value(table, id).await?.is_some();
    if !in_set && id_exists_anywhere(db, table, id).await? {
        return Err(held_outside(table, id));
    }
    require_fits(db, table, id, record).await
}

/// Checks before a patch of `id`: the row must be in the set (NotFound
/// otherwise), a table whose id is an expression can't have a column it reads
/// changed (the row would move to another id), and on a conditioned table the
/// patched row must stay in it (Conflict otherwise).
pub(crate) async fn guard_patch<T, E>(
    db: &T,
    table: &Table<T, E>,
    id: &T::Id,
    partial: &Record<T::Value>,
) -> Result<()>
where
    T: SetWrites,
    T::Value: Debug + std::fmt::Display,
    E: Entity<T::Value>,
{
    let Some(mut merged) = db.get_table_value(table, id).await? else {
        return Err(patch_not_found(table, id));
    };
    if let Some(id_expr) = table.id_expression()? {
        // The rendered expression names each column it reads, quoted.
        let reads = id_expr.preview();
        for (column, value) in partial.iter() {
            let changes = merged.get(column).map(|v| T::into_cbor(v.clone()))
                != Some(T::into_cbor(value.clone()));
            if changes && reads.contains(&T::quoted(column).preview()) {
                return Err(error!(
                    format!(
                        "patching `{column}` would change the id of `{id}` in `{}`, which is \
                         computed from it; delete the row and insert the new one instead",
                        table.table_name()
                    ),
                    table = table.table_name(),
                    column = column.as_str()
                )
                .mark_conflict());
            }
        }
    }
    if table.conditions().next().is_some() {
        for (k, v) in partial.iter() {
            merged.insert(k.clone(), v.clone());
        }
        if !row_in_set(db, table, &merged).await? {
            return Err(patch_leaves_set(table, id));
        }
    }
    Ok(())
}

/// Check before an insert whose id the database generates: the record must
/// belong to the set (Conflict otherwise), now or at commit as `check` says.
pub(crate) async fn guard_new_row<T, E>(
    db: &T,
    table: &Table<T, E>,
    record: &Record<T::Value>,
    check: &InsertCheck,
) -> Result<()>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if check.at_commit() {
        return Ok(());
    }
    new_row_fits(db, table, record).await
}

/// The record for a generated id must belong to the set, checked now
/// whatever its conditions read: MySQL finds the row of an id expression by
/// its values, through the set, so it can't be checked at commit.
pub(crate) async fn new_row_fits<T, E>(
    db: &T,
    table: &Table<T, E>,
    record: &Record<T::Value>,
) -> Result<()>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    if !row_in_set(db, table, record).await? {
        return Err(new_row_not_in_set(table));
    }
    Ok(())
}

/// The record stored under `id` must satisfy the table's conditions.
async fn require_fits<T, E>(
    db: &T,
    table: &Table<T, E>,
    id: &T::Id,
    record: &Record<T::Value>,
) -> Result<()>
where
    T: SetWrites,
    E: Entity<T::Value>,
{
    let mut row = record.clone();
    row.insert(table.id_field_name(), T::id_cell(table, id));
    if !row_in_set(db, table, &row).await? {
        return Err(not_in_set(table, id));
    }
    Ok(())
}

/// Insert or replace of an id that a row outside the table's conditions holds.
pub(crate) fn held_outside<T, E>(table: &Table<T, E>, id: &T::Id) -> VantageError
where
    T: TableSource,
    T::Id: Debug,
    E: Entity<T::Value>,
{
    error!(
        "id is held by a row outside this set",
        table = table.table_name(),
        id = id,
        outside_set = table.table_name()
    )
    .mark_conflict()
}

/// A written row that would not satisfy the table's conditions.
pub(crate) fn not_in_set<T, E>(table: &Table<T, E>, id: &T::Id) -> VantageError
where
    T: TableSource,
    T::Id: Debug,
    E: Entity<T::Value>,
{
    error!(
        "record does not belong to this set",
        table = table.table_name(),
        id = id,
        outside_set = table.table_name()
    )
    .mark_conflict()
}

/// A patch whose merged row would no longer satisfy the table's conditions.
pub(crate) fn patch_leaves_set<T, E>(table: &Table<T, E>, id: &T::Id) -> VantageError
where
    T: TableSource,
    T::Id: Debug,
    E: Entity<T::Value>,
{
    error!(
        "patch would move the row out of this set",
        table = table.table_name(),
        id = id,
        outside_set = table.table_name()
    )
    .mark_conflict()
}

/// Patch of a row that is missing or outside the table's conditions.
pub(crate) fn patch_not_found<T, E>(table: &Table<T, E>, id: &T::Id) -> VantageError
where
    T: TableSource,
    T::Id: Debug,
    E: Entity<T::Value>,
{
    let mut error = error!("Row not found", table = table.table_name(), id = id).mark_not_found();
    // Without conditions every row is inside the set: a missing one is a bad id.
    if table.conditions().next().is_some() {
        error.context.insert(
            "outside_set".to_string(),
            format!("{:?}", table.table_name()),
        );
    }
    error
}

/// A record for a generated id that would not satisfy the table's conditions.
pub(crate) fn new_row_not_in_set<T, E>(table: &Table<T, E>) -> VantageError
where
    T: TableSource,
    E: Entity<T::Value>,
{
    error!(
        "record does not belong to this set",
        table = table.table_name(),
        outside_set = table.table_name()
    )
    .mark_conflict()
}

/// `insert` turned into an upsert on the id alone: `ON CONFLICT (id) DO UPDATE
/// SET k = excluded.k` for each key of `record`, `DO NOTHING` when it is empty.
/// A clash on another UNIQUE column stays an error and leaves that row alone,
/// unlike `INSERT OR REPLACE` or MySQL's `ON DUPLICATE KEY UPDATE`.
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub(crate) fn upsert_on_id<V>(
    insert: Expression<V>,
    id_field: &str,
    record: &Record<V>,
) -> Expression<V>
where
    V: Clone,
    Identifier: Expressive<V>,
{
    if record.is_empty() {
        return expr_any!(
            "{} ON CONFLICT ({}) DO NOTHING",
            (insert),
            (ident(id_field))
        );
    }
    let set: Vec<Expression<V>> = record
        .keys()
        .map(|k| expr_any!("{} = excluded.{}", (ident(k)), (ident(k))))
        .collect();
    expr_any!(
        "{} ON CONFLICT ({}) DO UPDATE SET {}",
        (insert),
        (ident(id_field)),
        (Expression::from_vec(set, ", "))
    )
}

/// Re-read a row after its UPDATE. The patch paths check the row is in the
/// set before updating, so this only fails when another writer deleted or
/// moved the row in between: the UPDATE doesn't report that, and a row that
/// isn't there afterwards is NotFound.
pub(crate) async fn refetch_after_patch<T, E>(
    source: &T,
    table: &Table<T, E>,
    id: &T::Id,
) -> Result<Record<T::Value>>
where
    T: TableSource,
    T::Id: Debug,
    E: Entity<T::Value>,
{
    source
        .get_table_value(table, id)
        .await?
        .ok_or_else(|| error!("Row not found after patch", id = id.clone()).mark_not_found())
}
