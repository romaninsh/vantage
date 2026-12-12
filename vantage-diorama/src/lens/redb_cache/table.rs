//! [`RedbCacheTable`]: one Dio's rows in a redb table of the Lens's file.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use redb::{
    Database, ReadOnlyTable, ReadableTable, ReadableTableMetadata, Table, WriteTransaction,
};
use vantage_core::{Result, error};
use vantage_types::Record;

use super::{blocking, meta, status, table_def, write_txn};
use crate::lens::cache_backend::{CacheStatus, CacheTable};

type Row = (Record<CborValue>, CacheStatus);

/// Open the redb table `table` in `txn`, creating it if needed.
fn open_for_write<'t>(
    txn: &'t WriteTransaction,
    table: &str,
) -> Result<Table<'t, &'static str, &'static [u8]>> {
    txn.open_table(table_def(table)).map_err(|e| {
        error!(
            "redb open_table failed",
            table = table,
            detail = e.to_string()
        )
    })
}

pub struct RedbCacheTable {
    db: Arc<Database>,
    name: String,
}

impl RedbCacheTable {
    pub(super) fn new(db: Arc<Database>, name: String) -> Self {
        Self { db, name }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// Run `read` over the redb table `table` in a read transaction. A table
    /// nothing was ever written to doesn't exist yet, and reads as `absent`.
    pub(super) async fn read<T, F>(&self, table: String, absent: T, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&ReadOnlyTable<&'static str, &'static [u8]>) -> Result<T> + Send + 'static,
    {
        let db = self.db.clone();
        blocking(move || {
            let txn = db
                .begin_read()
                .map_err(|e| error!("redb begin_read failed", detail = e.to_string()))?;
            let opened = match txn.open_table(table_def(&table)) {
                Ok(t) => t,
                Err(redb::TableError::TableDoesNotExist(_)) => return Ok(absent),
                Err(e) => {
                    return Err(error!(
                        "redb open_table failed",
                        table = table,
                        detail = e.to_string()
                    ));
                }
            };
            read(&opened)
        })
        .await
    }

    /// Run `write` over the redb table `table` in one committed write
    /// transaction, creating the table if needed.
    pub(super) async fn write<F>(&self, table: String, write: F) -> Result<()>
    where
        F: for<'t> FnOnce(&mut Table<'t, &'static str, &'static [u8]>) -> Result<()>
            + Send
            + 'static,
    {
        let db = self.db.clone();
        blocking(move || write_txn(&db, |txn| write(&mut open_for_write(txn, &table)?))).await
    }

    /// The rows in the order they first arrived, as the memory cache lists
    /// its own. redb iterates by key, and a key is the id as text (1, 10,
    /// 11, 2), which is no order a source ever served. A view opened over a
    /// warm cache shows the rows as listed here until its fetch lands, and
    /// rows cached a window at a time arrived in the source's order.
    ///
    /// A row with no arrival number (cached before rows were numbered)
    /// comes after the numbered ones, whole-number ids in number order.
    async fn list_rows(&self) -> Result<IndexMap<String, Row>> {
        let db = self.db.clone();
        let name = self.name.clone();
        blocking(move || {
            let txn = db
                .begin_read()
                .map_err(|e| error!("redb begin_read failed", detail = e.to_string()))?;
            let table = match txn.open_table(table_def(&name)) {
                Ok(table) => table,
                Err(redb::TableError::TableDoesNotExist(_)) => return Ok(IndexMap::new()),
                Err(e) => {
                    return Err(error!(
                        "redb open_table failed",
                        table = name,
                        detail = e.to_string()
                    ));
                }
            };
            let order = match txn.open_table(table_def(&meta::order_table_name(&name))) {
                Ok(order) => Some(order),
                Err(redb::TableError::TableDoesNotExist(_)) => None,
                Err(e) => {
                    return Err(error!(
                        "redb open_table failed",
                        table = name,
                        detail = e.to_string()
                    ));
                }
            };
            let mut rows = Vec::new();
            let iter = table
                .iter()
                .map_err(|e| error!("redb iter failed", detail = e.to_string()))?;
            for entry in iter {
                let (k, v) =
                    entry.map_err(|e| error!("redb iter entry failed", detail = e.to_string()))?;
                let arrived = match &order {
                    Some(order) => arrival(order, k.value())?,
                    None => None,
                };
                rows.push((
                    arrived.unwrap_or(u64::MAX),
                    k.value().to_string(),
                    status::decode(v.value())?,
                ));
            }
            rows.sort_by(|(a, a_id, _), (b, b_id, _)| a.cmp(b).then_with(|| id_order(a_id, b_id)));
            Ok(rows.into_iter().map(|(_, id, row)| (id, row)).collect())
        })
        .await
    }

    async fn get_row(&self, id: &str) -> Result<Option<Row>> {
        let id = id.to_string();
        self.read(self.name.clone(), None, move |table| {
            let row = table
                .get(id.as_str())
                .map_err(|e| error!("redb get failed", detail = e.to_string()))?;
            row.map(|v| status::decode(v.value())).transpose()
        })
        .await
    }

    /// Write `rows`, numbering each id the table hasn't held before, in one
    /// transaction. A row written again keeps its number.
    async fn put_rows(&self, rows: Vec<(String, Vec<u8>)>) -> Result<()> {
        let db = self.db.clone();
        let name = self.name.clone();
        blocking(move || {
            write_txn(&db, |txn| {
                let mut table = open_for_write(txn, &name)?;
                let mut order = open_for_write(txn, &meta::order_table_name(&name))?;
                let first = arrival(&order, meta::NEXT_ARRIVAL)?.unwrap_or(0);
                let mut next = first;
                for (id, bytes) in &rows {
                    table
                        .insert(id.as_str(), bytes.as_slice())
                        .map_err(|e| error!("redb insert failed", detail = e.to_string()))?;
                    if arrival(&order, id)?.is_none() {
                        number(&mut order, id, next)?;
                        next += 1;
                    }
                }
                if next != first {
                    number(&mut order, meta::NEXT_ARRIVAL, next)?;
                }
                Ok(())
            })
        })
        .await
    }
}

/// The arrival number the order table holds under `key`.
fn arrival(
    order: &impl ReadableTable<&'static str, &'static [u8]>,
    key: &str,
) -> Result<Option<u64>> {
    let Some(raw) = order
        .get(key)
        .map_err(|e| error!("redb get failed", detail = e.to_string()))?
    else {
        return Ok(None);
    };
    let bytes: [u8; 8] = raw
        .value()
        .try_into()
        .map_err(|_| error!("redb order: malformed value", key = key))?;
    Ok(Some(u64::from_le_bytes(bytes)))
}

fn number(order: &mut Table<'_, &'static str, &'static [u8]>, key: &str, value: u64) -> Result<()> {
    order
        .insert(key, value.to_le_bytes().as_slice())
        .map_err(|e| error!("redb insert failed", detail = e.to_string()))?;
    Ok(())
}

#[async_trait]
impl CacheTable for RedbCacheTable {
    async fn list_values(&self) -> Result<IndexMap<String, Record<CborValue>>> {
        Ok(self
            .list_rows()
            .await?
            .into_iter()
            .map(|(id, (record, _))| (id, record))
            .collect())
    }

    async fn get_value(&self, id: &str) -> Result<Option<Record<CborValue>>> {
        Ok(self.get_row(id).await?.map(|(record, _)| record))
    }

    async fn insert_value(&self, id: &str, record: &Record<CborValue>) -> Result<()> {
        self.insert_value_with_status(id, record, CacheStatus::Complete)
            .await
    }

    async fn insert_values(&self, rows: IndexMap<String, Record<CborValue>>) -> Result<()> {
        let encoded = rows
            .into_iter()
            .map(|(id, record)| Ok((id, status::encode(&record, CacheStatus::Complete)?)))
            .collect::<Result<Vec<_>>>()?;
        self.put_rows(encoded).await
    }

    async fn delete_value(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        let db = self.db.clone();
        let name = self.name.clone();
        blocking(move || {
            write_txn(&db, |txn| {
                for table in [name.clone(), meta::order_table_name(&name)] {
                    open_for_write(txn, &table)?
                        .remove(id.as_str())
                        .map_err(|e| error!("redb remove failed", detail = e.to_string()))?;
                }
                Ok(())
            })
        })
        .await
    }

    /// The rows and the refresh and copy times go in one transaction, so no
    /// refresh can stamp the table between them and leave it empty but fresh.
    async fn clear(&self) -> Result<()> {
        let db = self.db.clone();
        let rows = self.name.clone();
        let meta_table = meta::meta_table_name(&self.name);
        blocking(move || {
            write_txn(&db, |txn| {
                {
                    let mut opened = open_for_write(txn, &meta_table)?;
                    for key in [meta::REFRESHED_AT, meta::COPIED_AT] {
                        opened
                            .remove(key)
                            .map_err(|e| error!("redb remove failed", detail = e.to_string()))?;
                    }
                }
                for table in [rows.clone(), meta::order_table_name(&rows)] {
                    txn.delete_table(table_def(&table))
                        .map_err(|e| error!("redb delete_table failed", detail = e.to_string()))?;
                }
                Ok(())
            })
        })
        .await
    }

    async fn count(&self) -> Result<i64> {
        self.read(self.name.clone(), 0, |table| {
            Ok(table
                .len()
                .map_err(|e| error!("redb len failed", detail = e.to_string()))?
                as i64)
        })
        .await
    }

    async fn meta_total(&self) -> Result<Option<u64>> {
        self.stored_total().await
    }

    async fn set_meta_total(&self, total: u64) -> Result<()> {
        self.store_total(total).await
    }

    async fn meta_refreshed_at(&self) -> Result<Option<SystemTime>> {
        self.stored_time(meta::REFRESHED_AT).await
    }

    async fn set_meta_refreshed_at(&self, at: SystemTime) -> Result<()> {
        self.store_time(meta::REFRESHED_AT, at).await
    }

    async fn meta_copied_at(&self) -> Result<Option<SystemTime>> {
        self.stored_time(meta::COPIED_AT).await
    }

    async fn set_meta_copied_at(&self, at: SystemTime) -> Result<()> {
        self.store_time(meta::COPIED_AT, at).await
    }

    async fn insert_value_with_status(
        &self,
        id: &str,
        record: &Record<CborValue>,
        status: CacheStatus,
    ) -> Result<()> {
        let bytes = status::encode(record, status)?;
        self.put_rows(vec![(id.to_string(), bytes)]).await
    }

    async fn get_value_with_status(&self, id: &str) -> Result<Option<Row>> {
        self.get_row(id).await
    }

    async fn list_values_with_status(&self) -> Result<IndexMap<String, Row>> {
        self.list_rows().await
    }
}

/// Ids that are whole numbers in number order, before every other id; the
/// rest as text.
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.parse::<i128>(), b.parse::<i128>()) {
        (Ok(x), Ok(y)) => x.cmp(&y).then_with(|| a.cmp(b)),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}
