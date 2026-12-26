//! Columns declared as `TimeDelta` hold the canonical duration of
//! [`vantage_types::temporal`], whatever form a record or a condition gives
//! it in, so that one length has one index key. An index holds those keys in
//! byte order, which isn't the order of the lengths: look one up, never scan
//! a range of them.

use std::collections::HashSet;

use vantage_core::{Result, VantageError};
use vantage_table::table::Table;
use vantage_types::temporal::duration_cell;
use vantage_types::{Entity, Record};

use crate::condition::RedbCondition;
use crate::redb::Redb;
use crate::types::AnyRedbType;

/// The names of a table's duration columns.
pub(crate) struct Durations(HashSet<String>);

impl Durations {
    pub(crate) fn of<E: Entity<AnyRedbType>>(table: &Table<Redb, E>) -> Self {
        Self(table.duration_columns().map(String::from).collect())
    }

    /// A stored `record` as a read returns it.
    pub(crate) fn read(&self, mut record: Record<AnyRedbType>) -> Result<Record<AnyRedbType>> {
        for (column, value) in record.iter_mut() {
            self.convert(column, value)?;
        }
        Ok(record)
    }

    /// `record` as it is stored.
    pub(crate) fn write(&self, record: &Record<AnyRedbType>) -> Result<Record<AnyRedbType>> {
        self.read(record.clone())
            .map_err(VantageError::mark_invalid_value)
    }

    /// `condition` with its values as they are stored.
    pub(crate) fn condition(&self, mut condition: RedbCondition) -> Result<RedbCondition> {
        let (column, values) = match &mut condition {
            RedbCondition::Eq { column, value } => (column, std::slice::from_mut(value)),
            RedbCondition::In { column, values } => (column, values.as_mut_slice()),
            _ => return Ok(condition),
        };
        for value in values {
            self.convert(column, value)
                .map_err(VantageError::mark_invalid_value)?;
        }
        Ok(condition)
    }

    /// `value` of `column` in the one form it is stored and returned in.
    pub(crate) fn convert(&self, column: &str, value: &mut AnyRedbType) -> Result<()> {
        if self.0.contains(column) {
            *value = AnyRedbType::untyped(duration_cell(column, value.value())?);
        }
        Ok(())
    }
}
