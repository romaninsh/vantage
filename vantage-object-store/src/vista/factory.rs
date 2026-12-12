use std::sync::Arc;

use vantage_core::Result;
use vantage_vista::{
    BuildContext, Capability, Column, ColumnFlag, Vista, VistaCapabilities, VistaMetadata,
};

use crate::client::ObjectStore;
use crate::vista::shell::ObjectShell;
use crate::vista::source::{ObjectTable, check_prefix};
use crate::vista::spec::ObjectTableSpec;

/// Builds an objects table's [`Vista`] over one bucket.
pub struct ObjectStoreVistaFactory {
    store: ObjectStore,
}

impl ObjectStoreVistaFactory {
    pub fn new(store: ObjectStore) -> Self {
        Self { store }
    }

    /// Every objects table has the same columns; `url` only with a
    /// `public_url`.
    ///
    /// A listing is in ascending key order and narrows by key only. Vista
    /// refuses a missing capability or `Orderable` flag as `Unsupported`,
    /// which `with_query` hands back for local evaluation. So the table
    /// advertises search, filter operators and ordering on every column,
    /// and the shell refuses what it can't do with a plain error.
    pub fn build_from_spec_in(&self, spec: ObjectTableSpec, _cx: &BuildContext) -> Result<Vista> {
        check_prefix(&spec.prefix)?;
        let mut columns = vec![
            Column::new("key", "string")
                .with_flag(ColumnFlag::Id)
                .with_flag(ColumnFlag::Title),
            Column::new("size", "bytes"),
            Column::new("content_type", "string"),
            Column::new("etag", "string"),
            Column::new("modified", "datetime"),
        ];
        if spec.public_url.is_some() {
            columns.push(Column::new("url", "string").with_flag(ColumnFlag::Calculated));
        }
        let metadata = columns
            .into_iter()
            .fold(VistaMetadata::new(), |metadata, column| {
                metadata.with_column(column.with_flag(ColumnFlag::Orderable))
            })
            .with_id_column("key");
        let capabilities: VistaCapabilities = [
            Capability::Delete,
            Capability::ConfineWrites,
            Capability::Order,
            Capability::Search,
            Capability::FilterOps,
            Capability::NativeConditions,
            Capability::Window,
            Capability::Cursor,
        ]
        .into_iter()
        .collect();
        let table = Arc::new(ObjectTable {
            store: self.store.clone(),
            prefix: spec.prefix,
            public_url: spec.public_url,
            cache_control: spec.cache_control,
        });
        Ok(Vista::new(
            spec.name,
            ObjectShell::new(table, metadata, capabilities),
        ))
    }
}
