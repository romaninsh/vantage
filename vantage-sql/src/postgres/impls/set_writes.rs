//! PostgreSQL's pieces of the set-confined writes in [`crate::set_writes`].

use ciborium::Value as CborValue;
use vantage_core::Result;
use vantage_expressions::{Expression, Expressive};
use vantage_table::table::Table;
use vantage_types::{Entity, Record};
use vantage_vista::Transaction;

use super::table_source::{id_param, stored_row};
use crate::condition::PostgresCondition;
use crate::postgres::PostgresDB;
use crate::postgres::types::AnyPostgresType;
use crate::primitives::identifier::ident;
use crate::set_writes::SetWrites;

impl SetWrites for PostgresDB {
    fn id_param<E: Entity<AnyPostgresType>>(table: &Table<Self, E>, id: &str) -> AnyPostgresType {
        id_param(table, id)
    }

    fn id_cell<E: Entity<AnyPostgresType>>(table: &Table<Self, E>, id: &str) -> AnyPostgresType {
        id_param(table, id)
    }

    fn null() -> AnyPostgresType {
        AnyPostgresType::untyped(CborValue::Null)
    }

    fn quoted(name: &str) -> Expression<AnyPostgresType> {
        ident(name).expr()
    }

    fn condition_expr(condition: &PostgresCondition) -> Expression<AnyPostgresType> {
        condition.clone().into_expr()
    }

    fn into_cbor(value: AnyPostgresType) -> CborValue {
        value.into_value()
    }

    fn join_transaction(&self, tx: &Transaction) -> Result<Self> {
        self.in_transaction(tx)
    }

    async fn stored_row<E: Entity<AnyPostgresType>>(
        &self,
        table: &Table<Self, E>,
        id: &str,
    ) -> Result<Option<Record<AnyPostgresType>>> {
        stored_row(self, table, id).await
    }
}
