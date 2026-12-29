//! Public types of the resolution result.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::platform::Platform;

pub const DEFAULT_INDEX: &str = "https://index.crates.io";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SourceId {
    Workspace(PathBuf),
    Path(PathBuf),
    Registry { index: String },
    Git { url: String, rev: String },
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let clean = |p: &Path| p.to_string_lossy().replace('\\', "/");
        match self {
            SourceId::Workspace(p) => write!(f, "workspace+{}", clean(p)),
            SourceId::Path(p) => write!(f, "path+{}", clean(p)),
            SourceId::Registry { index } => write!(f, "registry+{index}"),
            SourceId::Git { url, rev } => write!(f, "git+{url}#{rev}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PackageId {
    pub name: String,
    pub version: Version,
    pub source: SourceId,
}

impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ({})", self.name, self.version, self.source)
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedEdge {
    pub package: PackageId,
    pub host: bool,
    pub kind: String,
    pub features: BTreeSet<String>,
    #[serde(default = "default_true")]
    pub default_features: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub artifact: Vec<String>,
    #[serde(default)]
    pub artifact_lib: bool,
    #[serde(default)]
    pub artifact_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedNode {
    pub id: PackageId,
    pub features: BTreeSet<String>,
    #[serde(default)]
    pub host_features: BTreeSet<String>,
    pub dependencies: BTreeMap<String, ResolvedEdge>,
    pub checksum: Option<String>,
    #[serde(default)]
    pub feature_map: BTreeMap<String, Vec<String>>,
}

/// Namespace of a feature activation: target/normal or host (build deps and
/// proc-macros).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FeaturesFor {
    NormalOrDev,
    HostDep,
}

impl FeaturesFor {
    pub fn from_host(host: bool) -> Self {
        if host {
            FeaturesFor::HostDep
        } else {
            FeaturesFor::NormalOrDev
        }
    }
}

/// One `(package, namespace)` entry of the narrowed feature graph.
#[derive(Debug, Clone)]
pub struct ResolvedFeatureSet {
    pub package: PackageId,
    pub features_for: FeaturesFor,
    pub features: BTreeSet<String>,
    pub dependencies: BTreeSet<String>,
}

/// Result of the post-resolution feature pass.
#[derive(Debug, Clone, Default)]
pub struct ResolvedFeatures {
    sets: BTreeMap<(PackageId, FeaturesFor), ResolvedFeatureSet>,
}

impl ResolvedFeatures {
    pub(crate) fn insert(&mut self, set: ResolvedFeatureSet) {
        self.sets
            .insert((set.package.clone(), set.features_for), set);
    }

    pub fn features(&self, package: &PackageId, host: bool) -> Option<&BTreeSet<String>> {
        self.sets
            .get(&(package.clone(), FeaturesFor::from_host(host)))
            .map(|set| &set.features)
    }

    pub fn is_dep_activated(&self, package: &PackageId, host: bool, alias: &str) -> bool {
        self.sets
            .get(&(package.clone(), FeaturesFor::from_host(host)))
            .map(|set| set.dependencies.contains(alias))
            .unwrap_or(false)
    }

    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    pub fn sets(&self) -> impl Iterator<Item = &ResolvedFeatureSet> {
        self.sets.values()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resolve {
    pub root: PackageId,
    #[serde(with = "nodes_as_vec")]
    pub nodes: BTreeMap<PackageId, ResolvedNode>,
}

mod nodes_as_vec {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{PackageId, ResolvedNode};

    pub(super) fn serialize<S>(
        nodes: &BTreeMap<PackageId, ResolvedNode>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        nodes.values().collect::<Vec<_>>().serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<BTreeMap<PackageId, ResolvedNode>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let nodes = Vec::<ResolvedNode>::deserialize(deserializer)?;
        Ok(nodes
            .into_iter()
            .map(|node| (node.id.clone(), node))
            .collect())
    }
}

/// Allows the resolver to read the manifest of a git dependency without
/// coupling to the fetcher (which depends on the types of this module).
pub trait GitSourceProvider: Send + Sync {
    fn manifest(&self, url: &str, rev: &str) -> Result<PathBuf>;
}

pub struct ResolveOptions {
    pub platform: Platform,
    pub include_dev: bool,
    pub git: Option<Arc<dyn GitSourceProvider>>,
    pub assignments: BTreeMap<String, BTreeSet<Version>>,
    pub forced_features: BTreeSet<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub incompatible_rust_versions: Option<String>,
    pub pins: BTreeMap<String, Version>,
    pub patches: BTreeMap<String, crate::manifest::Package>,
    pub feature_packages: Option<BTreeSet<String>>,
    pub include_inactive_targets: bool,
    pub index: String,
}

impl ResolveOptions {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            include_dev: true,
            git: None,
            assignments: BTreeMap::new(),
            forced_features: BTreeSet::new(),
            all_features: false,
            no_default_features: false,
            incompatible_rust_versions: None,
            pins: BTreeMap::new(),
            patches: BTreeMap::new(),
            feature_packages: None,
            include_inactive_targets: false,
            index: DEFAULT_INDEX.into(),
        }
    }

    pub fn allows_incompatible_rust(&self) -> bool {
        matches!(
            self.incompatible_rust_versions.as_deref(),
            Some("allow") | Some("fallback")
        )
    }

    pub fn with_git(mut self, provider: Arc<dyn GitSourceProvider>) -> Self {
        self.git = Some(provider);
        self
    }
}

/// Identity of a package inside the solver, before or after choosing a version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum PackageKey {
    Registry { name: String, slot: u32 },
    Local(PathBuf),
    Git { url: String, rev: String },
}

pub(crate) const UNRESOLVED: u32 = u32::MAX;
