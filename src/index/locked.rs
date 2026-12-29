//! An index provider that uses `Updraft.lock` as a source of pinned versions.
//!
//! This matters for a platform-independent resolve: when resolving for all
//! platforms offline, most crates are already pinned in the lockfile and their
//! sparse-index entry is not cached. Instead of failing, synthesize a
//! minimal `IndexVersion` from the lockfile entry. The resolver only needs the
//! version, checksum and (for new versions) the dependency/feature metadata.

use std::collections::BTreeMap;

use anyhow::Result;

use crate::index::{IndexProvider, IndexVersion};
use crate::lockfile::Lockfile;
use crate::resolver::DEFAULT_INDEX;

/// Wraps the real index. `locked` versions are answered locally; everything
/// else falls through to the upstream provider.
pub struct LockedIndex<'a> {
    upstream: &'a dyn IndexProvider,
    locked: BTreeMap<String, Vec<(String, Option<String>)>>,
}

impl<'a> LockedIndex<'a> {
    pub fn new(upstream: &'a dyn IndexProvider, lock: Option<&Lockfile>) -> Self {
        let mut locked: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
        if let Some(lock) = lock {
            for package in lock.packages.values() {
                let registry = package.source.starts_with("registry+");
                if registry && !package.checksum.as_deref().unwrap_or_default().is_empty() {
                    locked
                        .entry(package.name.clone())
                        .or_default()
                        .push((package.version.clone(), package.checksum.clone()));
                }
            }
        }
        Self { upstream, locked }
    }
}

impl IndexProvider for LockedIndex<'_> {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        let mut versions = match self.upstream.versions(name) {
            Ok(versions) => versions,
            Err(error) => {
                let pinned = self.locked.get(name).cloned().unwrap_or_default();
                if pinned.is_empty() {
                    return Err(error);
                }
                return Ok(pinned
                    .into_iter()
                    .map(|(vers, cksum)| IndexVersion {
                        name: name.to_owned(),
                        vers,
                        deps: Vec::new(),
                        cksum,
                        features: BTreeMap::new(),
                        features2: None,
                        yanked: false,
                        rust_version: None,
                    })
                    .collect());
            }
        };
        // Merge in pinned versions missing from a stale offline cache.
        for (vers, cksum) in self.locked.get(name).cloned().unwrap_or_default() {
            if !versions.iter().any(|entry| entry.vers == vers) {
                versions.push(IndexVersion {
                    name: name.to_owned(),
                    vers,
                    deps: Vec::new(),
                    cksum,
                    features: BTreeMap::new(),
                    features2: None,
                    yanked: false,
                    rust_version: None,
                });
            }
        }
        Ok(versions)
    }
}

/// Source URL of crates.io, for recognizing locked registry entries.
pub(crate) fn is_crates_io(source: &str) -> bool {
    source == format!("registry+{DEFAULT_INDEX}")
        || source == "registry+https://github.com/rust-lang/crates.io-index"
}
