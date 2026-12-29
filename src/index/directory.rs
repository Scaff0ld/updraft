//! Index served from a directory of unpacked crates (vendored sources, or the
//! overlay of freshly packaged crates).

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::Result;
use serde_json::Value;
use toml_edit::Table;

use super::{IndexProvider, IndexVersion};
use crate::manifest;

pub struct DirectoryIndex {
    root: PathBuf,
    packages: OnceLock<BTreeMap<String, Vec<PathBuf>>>,
}

impl DirectoryIndex {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            packages: OnceLock::new(),
        }
    }

    fn scan(&self) -> &BTreeMap<String, Vec<PathBuf>> {
        self.packages.get_or_init(|| {
            let mut map: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
            let Ok(entries) = fs::read_dir(&self.root) else {
                return map;
            };
            for entry in entries.flatten() {
                let dir = entry.path();
                let manifest_path = dir.join("Cargo.toml");
                if !manifest_path.is_file() {
                    continue;
                }
                if let Ok(package) = manifest::parse_package(&manifest_path, &Table::new()) {
                    map.entry(package.name.to_ascii_lowercase())
                        .or_default()
                        .push(dir);
                }
            }
            map
        })
    }
}

fn checksum_of(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(".cargo-checksum.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value.get("package")?.as_str().map(str::to_owned)
}

impl IndexProvider for DirectoryIndex {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        let Some(dirs) = self.scan().get(&name.to_ascii_lowercase()) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for dir in dirs {
            let package = manifest::parse_package(&dir.join("Cargo.toml"), &Table::new())?;
            out.push(IndexVersion {
                name: package.name.clone(),
                vers: package.version.clone(),
                deps: package
                    .dependencies
                    .iter()
                    .map(crate::resolver::dependency_to_index)
                    .collect(),
                cksum: checksum_of(dir),
                features: package.features.clone(),
                features2: None,
                yanked: false,
                rust_version: package.rust_version.clone(),
            });
        }
        Ok(out)
    }
}
