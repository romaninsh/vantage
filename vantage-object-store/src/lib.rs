//! S3-compatible object store client for one bucket: list, head, stream
//! down and up, copy, delete and presigned uploads. Works with S3, MinIO
//! and GCS, the last with HMAC keys or the environment's Google identity.
//!
//! Keys are full keys. Every key is checked with [`check_key`] and sent
//! percent-encoded, so a key with spaces or `+` reaches the object it names.
//!
//! [`ObjectStoreVistaFactory`] builds a bucket prefix as a Vista table whose
//! row keys are relative to the prefix.

mod client;
mod config;
mod identity;
mod key;
mod listing;
mod redact;
mod vista;

pub use client::{ObjectStore, PutOptions, UploadLink};
pub use config::{Auth, StoreConfig};
pub use key::check_key;
pub use listing::{ListPage, ObjectMeta};
pub use vista::{KeyPrefix, ObjectStoreVistaFactory, ObjectTable, ObjectTableSpec};

#[doc(hidden)]
pub mod __test_support {
    //! Internal hooks for integration tests under `tests/`. Not part of
    //! the public API.
    use std::path::PathBuf;

    use vantage_core::Result;

    pub use crate::identity::TokenSource;
    pub use crate::listing::parse_list;

    /// A token source with its endpoints moved, for a local stub.
    pub fn token_source(
        metadata_url: Option<String>,
        adc_path: Option<PathBuf>,
        token_url: String,
    ) -> TokenSource {
        TokenSource::with_endpoints(metadata_url, adc_path, token_url).unwrap()
    }

    /// The environment's own token source: metadata server, then ADC.
    pub fn default_token_source() -> Result<TokenSource> {
        TokenSource::new()
    }

    /// `(bucket, path_style)` for a bucket url.
    pub fn bucket_of(url: &str) -> Result<(String, bool)> {
        let endpoint = crate::config::Endpoint::parse(url)?;
        Ok((endpoint.bucket, endpoint.path_style))
    }
}
