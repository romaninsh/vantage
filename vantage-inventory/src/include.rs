//! The `!include <path>` pass, run on the parsed YAML before it becomes JSON
//! (`Value::Tagged` has no JSON form). Afterwards no tag is left: `!include`
//! is spliced, any other tag is an error naming the file and the tag.
//!
//! - The path is relative to the including file's directory and must stay
//!   under the project root.
//! - `.yaml` / `.yml` / `.json` are spliced as data; anything else is one string.
//! - A file included twice is read once; a cycle is an error listing the chain.
//! - Every resolved path is recorded so a watcher can reload dependents.
//! - A document loaded with a soft key tolerates a not-found include below a
//!   profile of that top-level key: the profile's whole value becomes a
//!   [`MISSING_INCLUDE_KEY`] marker and the missing path is recorded. Every
//!   other failure, and every other place, stays an error.
//!
//! YAML merge keys (`<<:`) are not applied, so `!include` cannot be combined
//! with them.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_yaml_ng::{Mapping, Value};

const INCLUDE_TAG: &str = "!include";

/// The key of the mapping that stands in for a profile whose `!include` file
/// is missing: `{ "$missing_include": { path, looked_at } }`.
pub(crate) const MISSING_INCLUDE_KEY: &str = "$missing_include";

/// A parsed, tag-free document, the files it pulled in through `!include`,
/// and a hash over its bytes plus every include's.
#[derive(Debug, Clone)]
pub struct Document {
    pub value: Value,
    pub includes: Vec<PathBuf>,
    pub hash: u64,
}

pub(crate) struct Includer {
    root: PathBuf,
    /// Keyed by [`Includer::soft_depth`] too: the same file expands to a
    /// marker under a profile and to an error anywhere else.
    cache: HashMap<(PathBuf, Option<usize>), Value>,
    includes: Vec<PathBuf>,
    /// Canonical paths being expanded, outermost first; a repeat is a cycle.
    stack: Vec<PathBuf>,
    hasher: DefaultHasher,
    /// The top-level key whose profiles survive a missing include.
    soft_key: Option<String>,
}

/// A not-found include below a profile of the soft key. It is an error until
/// the profile's mapping entry catches it and stores [`SoftMissing::marker`].
#[derive(Debug)]
struct SoftMissing {
    from: PathBuf,
    rel: String,
    looked_at: PathBuf,
}

impl SoftMissing {
    fn marker(&self) -> Value {
        let mut inner = Mapping::new();
        inner.insert("path".into(), Value::String(self.rel.clone()));
        inner.insert(
            "looked_at".into(),
            Value::String(self.looked_at.display().to_string()),
        );
        let mut outer = Mapping::new();
        outer.insert(MISSING_INCLUDE_KEY.into(), Value::Mapping(inner));
        Value::Mapping(outer)
    }
}

impl fmt::Display for SoftMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: include `{}` not found (looked at {})",
            self.from.display(),
            self.rel,
            self.looked_at.display()
        )
    }
}

impl std::error::Error for SoftMissing {}

/// `path` made absolute and free of `.` and `..`, resolved the way the OS
/// walks it: each existing component goes through symlinks before the next
/// `..` applies. Equals what `canonicalize` returns once the file is created.
fn settle(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut real = PathBuf::new();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                if tail.pop().is_none() {
                    real.pop();
                }
            }
            Component::CurDir => {}
            Component::Normal(name) if tail.is_empty() => {
                let next = real.join(name);
                match next.canonicalize() {
                    Ok(resolved) => real = resolved,
                    Err(_) => tail.push(name.to_os_string()),
                }
            }
            Component::Normal(name) => tail.push(name.to_os_string()),
            other => real.push(other),
        }
    }
    tail.into_iter().fold(real, |acc, part| acc.join(part))
}

impl Includer {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("project root {} is unreadable", root.display()))?;
        Ok(Self {
            root,
            cache: HashMap::new(),
            includes: Vec::new(),
            stack: Vec::new(),
            hasher: DefaultHasher::new(),
            soft_key: None,
        })
    }

    pub(crate) fn soft_below(mut self, key: &str) -> Self {
        self.soft_key = Some(key.to_string());
        self
    }

    pub(crate) fn hash_bytes(&mut self, bytes: &[u8]) {
        bytes.hash(&mut self.hasher);
    }

    pub(crate) fn finish(self, value: Value) -> Document {
        Document {
            value,
            includes: self.includes,
            hash: self.hasher.finish(),
        }
    }

    /// `file` need not exist on disk; only its directory is used.
    pub(crate) fn expand(&mut self, value: Value, file: &Path) -> Result<Value> {
        let base_dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        self.expand_in(value, &base_dir, file, &mut Vec::new())
    }

    fn expand_in(
        &mut self,
        value: Value,
        base_dir: &Path,
        file: &Path,
        keys: &mut Vec<String>,
    ) -> Result<Value> {
        match value {
            Value::Tagged(tagged) => {
                if tagged.tag != INCLUDE_TAG {
                    bail!(
                        "{}: unknown tag `{}` — only `{INCLUDE_TAG}` is supported",
                        file.display(),
                        tagged.tag
                    );
                }
                let Value::String(rel) = tagged.value else {
                    bail!(
                        "{}: `{INCLUDE_TAG}` takes a path string, got {}",
                        file.display(),
                        describe(&tagged.value)
                    );
                };
                self.include(&rel, base_dir, file, keys)
            }
            Value::Sequence(items) => {
                let defer = self.is_below_profile(keys);
                let mut pending = None;
                let mut out = Vec::with_capacity(items.len());
                for (at, item) in items.into_iter().enumerate() {
                    keys.push(at.to_string());
                    let item = self.expand_in(item, base_dir, file, keys);
                    keys.pop();
                    match item {
                        Err(e) if defer && e.is::<SoftMissing>() => {
                            pending.get_or_insert(e);
                        }
                        other => out.push(other?),
                    }
                }
                match pending {
                    Some(missing) => Err(missing),
                    None => Ok(Value::Sequence(out)),
                }
            }
            Value::Mapping(map) => {
                let profiles = self.is_soft_root(keys);
                // Below a profile a miss waits until every sibling has been
                // expanded, so it cannot hide a hard error beside it.
                let defer = self.is_below_profile(keys);
                let mut pending = None;
                let mut out = serde_yaml_ng::Mapping::with_capacity(map.len());
                for (k, v) in map {
                    let name = k.as_str().unwrap_or_default().to_string();
                    let k = self.expand_in(k, base_dir, file, keys)?;
                    keys.push(name);
                    let v = self.expand_in(v, base_dir, file, keys);
                    keys.pop();
                    let v = match v {
                        Err(e) if profiles => match e.downcast_ref::<SoftMissing>() {
                            Some(missing) => missing.marker(),
                            None => return Err(e),
                        },
                        Err(e) if defer && e.is::<SoftMissing>() => {
                            pending.get_or_insert(e);
                            continue;
                        }
                        other => other?,
                    };
                    out.insert(k, v);
                }
                match pending {
                    Some(missing) => Err(missing),
                    None => Ok(Value::Mapping(out)),
                }
            }
            scalar => Ok(scalar),
        }
    }

    /// The mapping whose entries are the profiles: the document's own soft key.
    fn is_soft_root(&self, keys: &[String]) -> bool {
        matches!((&self.soft_key, keys), (Some(soft), [first]) if soft == first)
    }

    /// Below a profile of the soft key.
    fn is_below_profile(&self, keys: &[String]) -> bool {
        matches!((&self.soft_key, keys), (Some(soft), [first, _, ..]) if soft == first)
    }

    /// How deep `keys` sit in the soft key's subtree (0, 1, or 2 for anything
    /// below a profile), `None` outside it. An include's expansion depends on
    /// nothing else.
    fn soft_depth(&self, keys: &[String]) -> Option<usize> {
        let soft = self.soft_key.as_ref()?;
        match keys.first() {
            Some(first) if first != soft => None,
            _ => Some(keys.len().min(2)),
        }
    }

    fn missing(&mut self, rel: &str, from: &Path, joined: &Path) -> anyhow::Error {
        let looked_at = settle(joined);
        if !looked_at.starts_with(&self.root) {
            return anyhow!(
                "{}: include `{rel}` escapes the project ({} is outside {})",
                from.display(),
                looked_at.display(),
                self.root.display()
            );
        }
        if !self.includes.contains(&looked_at) {
            self.includes.push(looked_at.clone());
        }
        // Without this a document whose only include is missing hashes like
        // its root's raw bytes, which is what a failed reload stores.
        looked_at.hash(&mut self.hasher);
        anyhow::Error::new(SoftMissing {
            from: from.to_path_buf(),
            rel: rel.to_string(),
            looked_at,
        })
    }

    fn include(
        &mut self,
        rel: &str,
        base_dir: &Path,
        from: &Path,
        keys: &mut Vec<String>,
    ) -> Result<Value> {
        let joined = base_dir.join(rel);
        let path = match joined.canonicalize() {
            Ok(path) => path,
            Err(e) if e.kind() == ErrorKind::NotFound && self.is_below_profile(keys) => {
                return Err(self.missing(rel, from, &joined));
            }
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "{}: include `{rel}` not found (looked at {})",
                        from.display(),
                        joined.display()
                    )
                });
            }
        };
        if !path.starts_with(&self.root) {
            bail!(
                "{}: include `{rel}` escapes the project ({} is outside {})",
                from.display(),
                path.display(),
                self.root.display()
            );
        }
        if let Some(at) = self.stack.iter().position(|p| p == &path) {
            let chain: Vec<String> = self.stack[at..]
                .iter()
                .chain(std::iter::once(&path))
                .map(|p| p.display().to_string())
                .collect();
            bail!("{}: include cycle: {}", from.display(), chain.join(" -> "));
        }
        let cache_key = (path.clone(), self.soft_depth(keys));
        if let Some(cached) = self.cache.get(&cache_key) {
            return Ok(cached.clone());
        }

        let bytes = std::fs::read(&path).with_context(|| {
            format!("{}: cannot read include {}", from.display(), path.display())
        })?;
        self.hash_bytes(&bytes);
        if !self.includes.contains(&path) {
            self.includes.push(path.clone());
        }

        let value = if is_data_file(&path) {
            let text = String::from_utf8(bytes).with_context(|| {
                format!(
                    "{}: include {} is not UTF-8",
                    from.display(),
                    path.display()
                )
            })?;
            let raw: Value = serde_yaml_ng::from_str(&text)
                .with_context(|| format!("parsing include {}", path.display()))?;
            self.stack.push(path.clone());
            let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
            let expanded = self.expand_in(raw, &base, &path, keys);
            self.stack.pop();
            expanded?
        } else {
            Value::String(String::from_utf8(bytes).with_context(|| {
                format!(
                    "{}: include {} is not UTF-8",
                    from.display(),
                    path.display()
                )
            })?)
        };
        self.cache.insert(cache_key, value.clone());
        Ok(value)
    }
}

fn is_data_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("yaml" | "yml" | "json")
    )
}

fn describe(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a bool",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Sequence(_) => "a sequence",
        Value::Mapping(_) => "a mapping",
        Value::Tagged(_) => "a tagged value",
    }
}
