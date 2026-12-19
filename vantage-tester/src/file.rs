mod clock;
pub(crate) mod validate;
mod values;

use indexmap::IndexMap;
use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;
use serde_yaml_ng::Value as Yaml;

pub use clock::{ClockOffset, ClockUnit};
pub use values::{Do, RecordSource, RequestFacts, Session, VarDef, WhatIf};

/// Stub answers by action name: the value a call returns, or `{ fails: "…" }`.
pub type Stubs = IndexMap<String, Value>;

/// One scenario file, `tests/scenarios/<name>.yaml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioFile {
    /// The project-relative, normalised path set by [`crate::load`] or [`crate::parse`]. The
    /// per-scenario seed hashes it.
    #[serde(skip)]
    pub path: String,
    #[serde(default)]
    pub fixtures: OneOrMany<String>,
    #[serde(default)]
    pub vars: IndexMap<String, VarDef>,
    pub scenarios: IndexMap<String, Scenario>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub session: Option<Session>,
    /// Absolute start time, carried as text for the host to parse.
    pub clock: Option<String>,
    pub extends: Option<String>,
    #[serde(default)]
    pub stub: Stubs,
    pub skip: Option<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub step: String,
    pub clock: Option<ClockOffset>,
    #[serde(rename = "as")]
    pub as_: Option<Session>,
    pub before: Option<String>,
    /// Rhai that installs after-write callbacks on the step's data while its `do` runs. A
    /// what-if's first step inherits it from the step it replaces; later steps don't.
    pub db: Option<String>,
    #[serde(rename = "do")]
    pub do_: Option<Do>,
    #[serde(default, deserialize_with = "asserts")]
    pub assert: Option<OneOrMany<String>>,
    pub fails: Option<String>,
    #[serde(default)]
    pub vars: IndexMap<String, VarDef>,
    #[serde(default)]
    pub stub: Stubs,
    pub what_if: Option<WhatIf>,
}

/// A YAML value written either as one item or as a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OneOrMany<T>(pub Vec<T>);

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        OneOrMany(Vec::new())
    }
}

impl<T> std::ops::Deref for OneOrMany<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

fn yaml_text(value: &Yaml) -> String {
    match value {
        Yaml::String(s) => s.clone(),
        other => serde_yaml_ng::to_string(other)
            .unwrap_or_default()
            .trim_end()
            .to_string(),
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OneOrMany<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        items(Yaml::deserialize(d)?)
            .into_iter()
            .map(|item| T::deserialize(item).map_err(D::Error::custom))
            .collect::<Result<_, _>>()
            .map(OneOrMany)
    }
}

fn items(value: Yaml) -> Vec<Yaml> {
    match value {
        Yaml::Sequence(items) => items,
        one => vec![one],
    }
}

/// `assert:` items are Rhai text; an unquoted `: ` in one makes YAML read a map, so say so.
fn asserts<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<OneOrMany<String>>, D::Error> {
    let value = Yaml::deserialize(d)?;
    if value.is_null() {
        return Ok(None);
    }
    for item in items(value.clone()) {
        if let Yaml::Mapping(map) = &item
            && let Some((k, v)) = map.iter().next().filter(|_| map.len() == 1)
        {
            return Err(D::Error::custom(format!(
                "`{}: {}` was read as a map: in YAML `: ` makes a map; quote the assert",
                yaml_text(k),
                yaml_text(v)
            )));
        }
    }
    OneOrMany::deserialize(value)
        .map(Some)
        .map_err(D::Error::custom)
}
