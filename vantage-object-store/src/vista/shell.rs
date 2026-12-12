use std::sync::Arc;

use async_trait::async_trait;
use chrono::SecondsFormat;
use ciborium::Value as CborValue;
use indexmap::IndexMap;
use vantage_core::{Result, VantageError, error};
use vantage_types::Record;
use vantage_vista::{
    Condition, FilterOp, NativeCondition, Page, Preview, SortDirection, TableShell,
    VistaCapabilities, VistaMetadata, condition_column_error,
};

use crate::key::check_key;
use crate::listing::ObjectMeta;
use crate::vista::source::ObjectTable;
use crate::vista::spec::KeyPrefix;

type Rec = Record<CborValue>;

/// The most keys one list request returns.
const PAGE: usize = 1000;

/// An objects table: one bucket listing under the table's prefix, narrowed
/// by key only.
#[derive(Clone)]
pub(crate) struct ObjectShell {
    table: Arc<ObjectTable>,
    metadata: VistaMetadata,
    capabilities: VistaCapabilities,
    /// Row keys start with this (from [`KeyPrefix`]).
    key_prefix: String,
    /// The one row key left by an equality on `key`.
    exact: Option<String>,
    /// The conditions contradict each other.
    empty: bool,
}

impl ObjectShell {
    pub(crate) fn new(
        table: Arc<ObjectTable>,
        metadata: VistaMetadata,
        capabilities: VistaCapabilities,
    ) -> Self {
        Self {
            table,
            metadata,
            capabilities,
            key_prefix: String::new(),
            exact: None,
            empty: false,
        }
    }

    fn list_prefix(&self) -> String {
        format!("{}{}", self.table.prefix, self.key_prefix)
    }

    fn contains(&self, key: &str) -> bool {
        !self.empty
            && key.starts_with(&self.key_prefix)
            && self.exact.as_deref().is_none_or(|exact| exact == key)
    }

    fn row(&self, meta: ObjectMeta) -> (String, Rec) {
        let key = meta
            .key
            .strip_prefix(&self.table.prefix)
            .unwrap_or(&meta.key)
            .to_string();
        let mut row = Rec::new();
        row.insert("key".into(), CborValue::Text(key.clone()));
        row.insert("size".into(), CborValue::Integer(meta.size.into()));
        row.insert(
            "content_type".into(),
            meta.content_type.map_or(CborValue::Null, CborValue::Text),
        );
        row.insert("etag".into(), CborValue::Text(meta.etag));
        row.insert(
            "modified".into(),
            CborValue::Tag(
                0,
                Box::new(CborValue::Text(
                    meta.modified.to_rfc3339_opts(SecondsFormat::AutoSi, true),
                )),
            ),
        );
        if let Some(url) = self.table.url_of(&key) {
            row.insert("url".into(), CborValue::Text(url));
        }
        (key, row)
    }

    /// The row for `key` by its metadata, when it is in the set.
    async fn head(&self, key: &str) -> Result<Option<(String, Rec)>> {
        check_key(key)?;
        if !self.contains(key) {
            return Ok(None);
        }
        let meta = self.table.store.head(&self.table.full_key(key)?).await?;
        Ok(meta.map(|meta| self.row(meta)))
    }
}

/// A refusal as a plain error, never `Unsupported`: `Vista::with_query`
/// would hand an `Unsupported` clause back for local evaluation, and an
/// objects table refuses rather than emulates.
fn refuse(what: &str) -> VantageError {
    error!("An objects table can't do this", refused = what.to_string())
}

#[async_trait]
impl TableShell for ObjectShell {
    fn metadata(&self) -> &VistaMetadata {
        &self.metadata
    }

    fn capabilities(&self) -> &VistaCapabilities {
        &self.capabilities
    }

    fn driver_name(&self) -> &'static str {
        "object_store"
    }

    fn preview(&self) -> Preview {
        if self.empty {
            return Preview::new().with_note("the conditions contradict; nothing is listed");
        }
        match &self.exact {
            Some(key) => Preview::new().with_query(format!("HEAD {}{key}", self.table.prefix)),
            None => Preview::new().with_query(format!("LIST prefix={}", self.list_prefix())),
        }
    }

    async fn list(&self) -> Result<IndexMap<String, Rec>> {
        if self.empty {
            return Ok(IndexMap::new());
        }
        if let Some(key) = &self.exact {
            return Ok(self.head(key).await?.into_iter().collect());
        }
        let prefix = self.list_prefix();
        let mut rows = IndexMap::new();
        let mut after = None;
        loop {
            let page = self
                .table
                .store
                .list(&prefix, after.as_deref(), PAGE)
                .await?;
            rows.extend(page.objects.into_iter().map(|meta| self.row(meta)));
            match page.next {
                Some(next) => after = Some(next),
                None => return Ok(rows),
            }
        }
    }

    async fn get(&self, id: &str) -> Result<Option<Rec>> {
        Ok(self.head(id).await?.map(|(_, row)| row))
    }

    async fn count(&self) -> Result<i64> {
        Ok(self.list().await?.len() as i64)
    }

    /// Walks the listing from its start every time: a remembered position
    /// would hide objects added since.
    async fn fetch_window(&self, offset: usize, limit: usize) -> Result<Page> {
        if self.empty || self.exact.is_some() {
            return Ok(Page::from_listing(self.list().await?, offset, limit));
        }
        let prefix = self.list_prefix();
        let end = offset.saturating_add(limit);
        let (mut at, mut after, mut ended) = (0, None, false);
        let mut rows = Vec::new();
        while at < end && !ended {
            let want = if at < offset { offset - at } else { end - at };
            let page = self
                .table
                .store
                .list(&prefix, after.as_deref(), want.min(PAGE))
                .await?;
            for meta in page.objects {
                if at >= offset && at < end {
                    rows.push(self.row(meta));
                }
                at += 1;
            }
            ended = page.next.is_none();
            after = page.next;
        }
        let page = Page::new(rows);
        Ok(if ended {
            page.with_total(at as i64)
        } else {
            page
        })
    }

    async fn fetch_cursor(
        &self,
        token: Option<CborValue>,
        limit: usize,
    ) -> Result<(Page, Option<CborValue>)> {
        let mut after = match token {
            None => None,
            Some(CborValue::Text(token)) => Some(token),
            Some(_) => {
                return Err(error!("Not a cursor this objects table made").mark_incorrect_usage());
            }
        };
        if self.empty || self.exact.is_some() {
            let rows = match after {
                None => self.list().await?.into_iter().collect(),
                Some(_) => Vec::new(),
            };
            return Ok((Page::new(rows), None));
        }
        let prefix = self.list_prefix();
        let mut rows = Vec::new();
        while rows.len() < limit {
            let page = self
                .table
                .store
                .list(&prefix, after.as_deref(), (limit - rows.len()).min(PAGE))
                .await?;
            rows.extend(page.objects.into_iter().map(|meta| self.row(meta)));
            after = page.next;
            if after.is_none() {
                break;
            }
        }
        Ok((Page::new(rows), after.map(CborValue::Text)))
    }

    /// Equality on `key` only; anything else is refused, never emulated.
    fn add_condition(&mut self, condition: &Condition) -> Result<()> {
        if condition.column != "key" {
            if !self.metadata.columns.contains_key(&condition.column) {
                return Err(condition_column_error(&self.metadata, &condition.column));
            }
            return Err(refuse("a condition on a column other than `key`"));
        }
        if !matches!(condition.op, FilterOp::Eq) {
            return Err(refuse("a `key` condition other than equality"));
        }
        let CborValue::Text(key) = &condition.value else {
            return Err(error!("A key condition takes text").mark_invalid_value());
        };
        check_key(key)?;
        if !self.contains(key) {
            self.empty = true;
        }
        self.exact = Some(key.clone());
        Ok(())
    }

    fn add_native_condition(&mut self, condition: NativeCondition) -> Result<()> {
        let KeyPrefix(prefix) = condition.downcast::<KeyPrefix>().map_err(|other| {
            error!(
                "An objects table takes only a `KeyPrefix` native condition",
                condition = other.key().to_string()
            )
            .mark_incorrect_usage()
        })?;
        if !prefix.is_empty() {
            check_key(prefix.strip_suffix('/').unwrap_or(&prefix))?;
        }
        if prefix.starts_with(&self.key_prefix) {
            self.key_prefix = prefix;
            if let Some(exact) = &self.exact
                && !exact.starts_with(&self.key_prefix)
            {
                self.empty = true;
            }
        } else if !self.key_prefix.starts_with(&prefix) {
            self.empty = true;
        }
        Ok(())
    }

    fn set_search(&mut self, text: Option<&str>) -> Result<()> {
        match text {
            None => Ok(()),
            Some(_) => Err(refuse("search")),
        }
    }

    /// A bucket lists in ascending key order, and nothing else.
    fn set_order(&mut self, order: Option<(&str, SortDirection)>) -> Result<()> {
        match order {
            None | Some(("key", SortDirection::Ascending)) => Ok(()),
            Some(_) => Err(refuse("an order other than ascending `key`")),
        }
    }

    /// Keys are unique, so the key order has no ties to break.
    fn add_order(&mut self, _column: &str, _dir: SortDirection) -> Result<()> {
        Ok(())
    }

    async fn delete(&self, id: &str) -> Result<()> {
        check_key(id)?;
        if !self.contains(id) {
            return Ok(());
        }
        self.table.store.delete(&self.table.full_key(id)?).await
    }
}
