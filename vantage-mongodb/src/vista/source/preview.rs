//! The read as it stands, rendered without sending it.

use vantage_vista::Preview;

use super::MongoTableShell;
use crate::mongodb::impls::table_source::read_select;

impl MongoTableShell {
    /// The read a list sends (collection, filter, projection, sort, limit),
    /// spelled the way `MongoSelect::preview` spells it: a `find`, or an
    /// `aggregate` over a pipeline view or joined columns. Filters are
    /// summarised by count. A read that an expression column or a join
    /// fails has no query: the note carries the error the read would return.
    pub(super) fn render_preview(&self) -> Preview {
        let source = self.table.data_source();
        let select = self.listed().and_then(|listed| read_select(&listed));
        let mut select = match select {
            Ok(select) => select,
            Err(e) => return Preview::new().with_note(format!("the query can't be built: {e}")),
        };
        select.collection = Some(
            source
                .read_collection_name(self.table.table_name())
                .to_string(),
        );
        Preview::new().with_query(select.preview())
    }
}
