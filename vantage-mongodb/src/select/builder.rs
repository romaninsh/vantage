//! Builder methods for MongoSelect — produce native MongoDB types
//! (filter Document, projection Document, sort Document, FindOptions).

use bson::Document;

use super::MongoSelect;
use crate::condition::resolve_conditions;
use crate::mongodb::MongoDB;

impl MongoSelect {
    /// Build the filter `Document` by resolving all conditions; `db` does
    /// the reads of a deferred one.
    pub async fn build_filter(&self, db: &MongoDB) -> vantage_core::Result<Document> {
        resolve_conditions(self.conditions.iter(), db).await
    }

    /// Build the projection `Document`. Returns `None` if all fields requested.
    /// A path under another projected one (`name.en_US` with `name`) is left
    /// out: MongoDB refuses the pair as a path collision, and the parent
    /// already carries it. Without `fields`, each excluded field is `0`;
    /// with them, `excluded` is ignored: a field asked for by name (a
    /// reference read's key) is read even where its column is inactive.
    /// An excluded sort key is read all the same: a cursor page asks for the
    /// next one by its last row's key.
    pub fn build_projection(&self) -> Option<Document> {
        let under = |field: &str, parent: &str| {
            field
                .strip_prefix(parent)
                .is_some_and(|rest| rest.starts_with('.'))
        };
        if self.fields.is_empty() {
            let sorted = |f: &str| {
                self.sort
                    .iter()
                    .any(|(key, _)| key == f || under(key, f) || under(f, key))
            };
            let proj: Document = self
                .excluded
                .iter()
                .filter(|f| !sorted(f) && !self.excluded.iter().any(|parent| under(f, parent)))
                .map(|f| (f.clone(), 0.into()))
                .collect();
            return (!proj.is_empty()).then_some(proj);
        }
        let mut proj = Document::new();
        for f in &self.fields {
            if !self.fields.iter().any(|parent| under(f, parent)) {
                proj.insert(f.as_str(), 1);
            }
        }
        Some(proj)
    }

    /// Build the sort `Document`. Returns `None` if no ordering.
    pub fn build_sort(&self) -> Option<Document> {
        if self.sort.is_empty() {
            return None;
        }
        let mut doc = Document::new();
        for (field, dir) in &self.sort {
            doc.insert(field.as_str(), *dir);
        }
        Some(doc)
    }

    /// Build `mongodb::options::FindOptions` from the current state. A
    /// positive limit is also the batch size, so a page arrives in one
    /// round trip instead of the server's default first batch plus `getMore`s.
    pub fn build_find_options(&self) -> mongodb::options::FindOptions {
        let mut opts = mongodb::options::FindOptions::default();
        opts.projection = self.build_projection();
        opts.sort = self.build_sort();
        opts.limit = self.limit;
        opts.batch_size = self
            .limit
            .filter(|&n| n > 0)
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        opts.skip = self.skip.map(|s| s as u64);
        opts
    }
}
