//! Binary columns never reach a Dio's cache. A list leaves them out already;
//! a row read by id from the master is stripped before it is cached or
//! announced, and [`BinaryFreeCache`] drops whatever still carries them. A
//! reader of one row (`get`, a record view) has them read from the master
//! for that row, and never stored.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::Result;
use vantage_dataset::traits::ReadableValueSet as _;
use vantage_types::Record;
use vantage_vista::{ColumnFamily, Vista};

use super::DioInner;
use crate::lens::{CacheStatus, CacheTable};

/// The binary columns of `master`.
pub(crate) fn binary_columns(master: &Vista) -> Vec<String> {
    master
        .columns()
        .iter()
        .filter(|(_, c)| c.family() == Some(ColumnFamily::Binary))
        .map(|(name, _)| name.clone())
        .collect()
}

fn strip(binary: &[String], row: &mut Record<CborValue>) {
    for name in binary {
        row.shift_remove(name);
    }
}

/// `cache`, dropping `master`'s binary columns from every row written to it;
/// `cache` itself when `master` has none.
pub(crate) fn binary_free(cache: Arc<dyn CacheTable>, master: &Vista) -> Arc<dyn CacheTable> {
    let binary = binary_columns(master);
    if binary.is_empty() {
        return cache;
    }
    Arc::new(BinaryFreeCache {
        inner: cache,
        binary,
    })
}

impl DioInner {
    /// Row `id` from the master, without its binary cells: the form the
    /// cache holds and events carry.
    pub(crate) async fn master_row(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        let mut row = self.master.get_value(id).await?;
        if let Some(row) = row.as_mut() {
            strip(&binary_columns(&self.master), row);
        }
        Ok(row)
    }

    /// `row` with row `id`'s binary cells read from the master, for one
    /// reader; nothing is stored. A row the master no longer holds is
    /// returned as it is.
    pub(crate) async fn with_binary(
        &self,
        id: &str,
        mut row: Record<CborValue>,
    ) -> Result<Record<CborValue>> {
        let binary = binary_columns(&self.master);
        if binary.is_empty() {
            return Ok(row);
        }
        if let Some(whole) = self.master.get_value(id).await? {
            for name in &binary {
                if let Some(value) = whole.get(name) {
                    row.insert(name.clone(), value.clone());
                }
            }
        }
        Ok(row)
    }
}

struct BinaryFreeCache {
    inner: Arc<dyn CacheTable>,
    binary: Vec<String>,
}

impl BinaryFreeCache {
    fn stripped(&self, record: &Record<CborValue>) -> Record<CborValue> {
        let mut record = record.clone();
        strip(&self.binary, &mut record);
        record
    }
}

#[async_trait]
impl CacheTable for BinaryFreeCache {
    async fn list_values(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        self.inner.list_values().await
    }

    async fn get_value(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        self.inner.get_value(id).await
    }

    async fn insert_value(&self, id: &str, record: &Record<CborValue>) -> Result<()> {
        self.inner.insert_value(id, &self.stripped(record)).await
    }

    async fn insert_values(&self, rows: IndexMap<String, Record<CborValue>>) -> Result<()> {
        let rows = rows
            .into_iter()
            .map(|(k, v)| {
                let v = self.stripped(&v);
                (k, v)
            })
            .collect();
        self.inner.insert_values(rows).await
    }

    async fn delete_value(&self, id: &str) -> Result<()> {
        self.inner.delete_value(id).await
    }

    async fn clear(&self) -> Result<()> {
        self.inner.clear().await
    }

    async fn count(&self) -> Result<i64> {
        self.inner.count().await
    }

    async fn meta_total(&self) -> Result<Option<u64>> {
        self.inner.meta_total().await
    }

    async fn set_meta_total(&self, total: u64) -> Result<()> {
        self.inner.set_meta_total(total).await
    }

    async fn meta_refreshed_at(&self) -> Result<Option<SystemTime>> {
        self.inner.meta_refreshed_at().await
    }

    async fn set_meta_refreshed_at(&self, at: SystemTime) -> Result<()> {
        self.inner.set_meta_refreshed_at(at).await
    }

    async fn meta_copied_at(&self) -> Result<Option<SystemTime>> {
        self.inner.meta_copied_at().await
    }

    async fn set_meta_copied_at(&self, at: SystemTime) -> Result<()> {
        self.inner.set_meta_copied_at(at).await
    }

    async fn get_value_with_status(
        &self,
        id: &str,
    ) -> Result<Option<(Record<CborValue>, CacheStatus)>> {
        self.inner.get_value_with_status(id).await
    }

    async fn insert_value_with_status(
        &self,
        id: &str,
        record: &Record<CborValue>,
        status: CacheStatus,
    ) -> Result<()> {
        self.inner
            .insert_value_with_status(id, &self.stripped(record), status)
            .await
    }

    async fn list_values_with_status(
        &self,
    ) -> Result<IndexMap<String, (Record<CborValue>, CacheStatus)>> {
        self.inner.list_values_with_status().await
    }
}
