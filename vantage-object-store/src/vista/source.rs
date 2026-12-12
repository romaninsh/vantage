use vantage_core::{Result, error};

use crate::client::ObjectStore;
use crate::key::{check_key, encode_key};

/// What the native actions need: the store, the prefix and the table's
/// options.
#[derive(Clone)]
pub struct ObjectTable {
    pub store: ObjectStore,
    pub prefix: String,
    pub public_url: Option<String>,
    pub cache_control: Option<String>,
}

impl ObjectTable {
    /// The bucket key for a row key, after checking the row key.
    pub fn full_key(&self, key: &str) -> Result<String> {
        check_key(key)?;
        Ok(format!("{}{key}", self.prefix))
    }

    /// `public_url` + `/` + the key, or `None` when the table has no
    /// public address.
    pub fn url_of(&self, key: &str) -> Option<String> {
        let base = self.public_url.as_deref()?;
        Some(format!(
            "{}/{}",
            base.trim_end_matches('/'),
            encode_key(key)
        ))
    }
}

/// An empty prefix lists the whole bucket; any other must name a folder.
pub(crate) fn check_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty() {
        return Ok(());
    }
    let Some(folder) = prefix.strip_suffix('/') else {
        return Err(error!("A table prefix ends with `/`", prefix = prefix).mark_invalid_value());
    };
    check_key(folder)
}
