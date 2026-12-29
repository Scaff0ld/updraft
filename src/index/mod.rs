//! Access to the crates.io sparse index.
//!
//! Formats and contract in this file; HTTP implementation in `sparse`.

mod directory;
mod fixture;
mod locked;
mod sparse;

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub use directory::DirectoryIndex;
pub use fixture::FixtureIndex;
pub use locked::LockedIndex;
pub use sparse::SparseIndex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexVersion {
    pub name: String,
    pub vers: String,
    #[serde(default)]
    pub deps: Vec<IndexDependency>,
    #[serde(default)]
    pub cksum: Option<String>,
    #[serde(default)]
    pub features: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub features2: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub yanked: bool,
    #[serde(default)]
    pub rust_version: Option<String>,
}

impl IndexVersion {
    pub fn version(&self) -> Result<semver::Version> {
        Ok(semver::Version::parse(&self.vers)?)
    }

    pub fn feature_definitions(&self) -> BTreeMap<String, Vec<String>> {
        let mut features = self.features.clone();
        if let Some(extra) = &self.features2 {
            features.extend(extra.clone());
        }
        features
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexDependency {
    pub name: String,
    pub req: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default = "yes")]
    pub default_features: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub git: Option<String>,
    #[serde(default)]
    pub rev: Option<String>,
    #[serde(default)]
    pub artifact: Vec<String>,
    #[serde(default)]
    pub artifact_lib: bool,
    #[serde(default)]
    pub artifact_target: Option<String>,
}

fn yes() -> bool {
    true
}

impl IndexDependency {
    pub fn is_build(&self) -> bool {
        self.kind.as_deref() == Some("build")
    }

    pub fn is_dev(&self) -> bool {
        self.kind.as_deref() == Some("dev")
    }
}

/// The index the resolver should use: the registry, a vendored directory that
/// replaces it, and/or an overlay of locally packaged crates on top.
pub struct SourceIndex {
    upstream: SparseIndex,
    replaced: Option<DirectoryIndex>,
    overlay: Option<DirectoryIndex>,
}

/// Opens the index honoring source replacement and the packaging overlay.
pub fn open(offline: bool) -> Result<SourceIndex> {
    let replaced = if crate::sources::replaces_crates_io() {
        crate::sources::directory().map(DirectoryIndex::new)
    } else {
        None
    };
    Ok(SourceIndex {
        upstream: SparseIndex::open(offline)?,
        replaced,
        overlay: crate::sources::overlay().map(DirectoryIndex::new),
    })
}

impl IndexProvider for SourceIndex {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        if let Some(directory) = &self.replaced {
            return directory.versions(name);
        }
        let local = match &self.overlay {
            Some(overlay) => overlay.versions(name)?,
            None => Vec::new(),
        };
        if local.is_empty() {
            return self.upstream.versions(name);
        }
        // Crates that only exist locally are not in the registry yet.
        let mut versions = self.upstream.versions(name).unwrap_or_default();
        versions.retain(|entry| !local.iter().any(|extra| extra.vers == entry.vers));
        versions.extend(local);
        Ok(versions)
    }
}

/// Abstraction so the resolver can be tested without a network.
pub trait IndexProvider {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>>;
}

/// Parses the NDJSON returned by the sparse index.
pub(super) fn parse_versions(text: &str, name: &str) -> Result<Vec<IndexVersion>> {
    let mut versions = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let version: IndexVersion = serde_json::from_str(line)
            .with_context(|| format!("invalid index entry for `{name}`"))?;
        versions.push(version);
    }
    if versions.is_empty() {
        return Err(anyhow::anyhow!("empty index for `{name}`"));
    }
    Ok(versions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_features2_over_features() {
        let line = r#"{"name":"ureq","vers":"2.12.1","deps":[],"cksum":"abc","features":{"proxy-from-env":[]},"features2":{"default":["tls","gzip"],"gzip":["dep:flate2"]},"yanked":false}"#;
        let versions = parse_versions(line, "ureq").unwrap();
        let definitions = versions[0].feature_definitions();
        assert_eq!(definitions["gzip"], vec!["dep:flate2"]);
        assert_eq!(definitions["default"], vec!["tls", "gzip"]);
        assert_eq!(definitions["proxy-from-env"], Vec::<String>::new());
    }

    #[test]
    fn parses_real_index_shape() {
        let line = r#"{"name":"serde","vers":"1.0.228","deps":[{"name":"serde_derive","req":"=1.0.228","features":[],"optional":true,"default_features":true,"target":null,"kind":"normal"}],"cksum":"abc","features":{"default":["std"],"std":[],"derive":["dep:serde_derive"]},"yanked":false,"rust_version":"1.56"}"#;
        let versions = parse_versions(line, "serde").unwrap();
        assert_eq!(versions[0].vers, "1.0.228");
        assert!(versions[0].deps[0].default_features);
        assert_eq!(versions[0].features["derive"], vec!["dep:serde_derive"]);
    }
}
