//! A toy kind for `api/<key>.yaml` files whose value is the raw document,
//! with or without `auth` as its soft include key. A broken reload is
//! reported on the kept leaf.

#![allow(dead_code)]

use vantage_inventory::{Depth, Document, Kind, Location, OnFailure, Stage};

pub struct Apis {
    pub soft_key: Option<&'static str>,
}

impl Apis {
    /// A missing `!include` under an `auth` profile marks that profile.
    pub fn soft() -> Self {
        Self {
            soft_key: Some("auth"),
        }
    }

    /// Every missing `!include` fails the file.
    pub fn hard() -> Self {
        Self { soft_key: None }
    }
}

impl Kind for Apis {
    type Value = serde_yaml_ng::Value;

    fn id(&self) -> &'static str {
        "api"
    }

    fn location(&self) -> Location {
        Location::Folder {
            name: "api",
            depth: Depth::Flat,
        }
    }

    fn parse(&self, _key: &str, doc: &Document) -> anyhow::Result<Self::Value> {
        Ok(doc.value.clone())
    }

    fn schema(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({ "type": "object" }))
    }

    fn soft_include_key(&self) -> Option<&'static str> {
        self.soft_key
    }

    fn on_reload_failure(&self, stage: Stage, _error: &anyhow::Error) -> OnFailure {
        OnFailure::Report(vec![format!("broken at {stage:?}")])
    }
}
