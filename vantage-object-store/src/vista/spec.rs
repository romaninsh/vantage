use vantage_vista::NativeCondition;

/// One table under a datasource's `tables:`. Objects tables have no
/// `table/*.yaml`; the loader makes this from the datasource's own block.
#[derive(Clone, Debug, Default)]
pub struct ObjectTableSpec {
    pub name: String,
    pub datasource: Option<String>,
    /// The key prefix the table lists under, ending in `/` (or empty for
    /// the whole bucket). Row keys are relative to it.
    pub prefix: String,
    pub public_url: Option<String>,
    pub cache_control: Option<String>,
}

/// Narrows an objects table to the keys starting with this text, sent to
/// the store as a list prefix. Vista has no starts-with operator, so the
/// condition is native.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyPrefix(pub String);

impl From<KeyPrefix> for NativeCondition {
    fn from(prefix: KeyPrefix) -> Self {
        let key = format!("key_prefix:{}", prefix.0);
        NativeCondition::new(prefix, key)
    }
}
