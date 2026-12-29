//! PubGrub resolution engine.
//!
//! PubGrub decides which versions exist in the solution. Our feature/edge
//! layer is applied afterwards on those versions. Each semver bucket
//! (`1.x`, `0.14.x`, `0.7.x`...) is a distinct package for pubgrub.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
};

use anyhow::{Result, anyhow};
use pubgrub::{
    DefaultStringReporter, Dependencies, DependencyConstraints, PackageResolutionStatistics,
    PubGrubError, Ranges, Reporter, resolve,
};
use semver::{Op, Version, VersionReq};
use toml_edit::Table;

use crate::{
    index::{IndexDependency, IndexProvider, IndexVersion},
    lockfile::Lockfile,
    manifest::{self, Package},
    platform::eval_cfg,
};

use super::ResolveOptions;

#[derive(Debug)]
struct ResolveError(String);

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ResolveError {}

impl From<anyhow::Error> for ResolveError {
    fn from(error: anyhow::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum PubPackage {
    Root(PathBuf),
    Registry { name: String, bucket: (u64, u64) },
    Local(PathBuf),
    Git { url: String, rev: String },
}

impl fmt::Display for PubPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PubPackage::Root(path) => write!(f, "root:{}", path.display()),
            PubPackage::Registry { name, bucket } => {
                write!(f, "{name}@{}.{}", bucket.0, bucket.1)
            }
            PubPackage::Local(path) => write!(f, "path:{}", path.display()),
            PubPackage::Git { url, rev } => write!(f, "git:{url}#{rev}"),
        }
    }
}

type VS = Ranges<Version>;

struct Provider<'a> {
    index: &'a dyn IndexProvider,
    options: &'a ResolveOptions,
    locked: BTreeMap<String, BTreeSet<Version>>,
    root: PathBuf,
    locals: BTreeMap<PathBuf, Package>,
}

impl<'a> Provider<'a> {
    fn rust_compatible(&self, entry: &IndexVersion) -> bool {
        entry
            .rust_version
            .as_ref()
            .and_then(|value| crate::platform::parse_loose_version(value))
            .map(|minimum| minimum <= self.options.platform.rust_version)
            .unwrap_or(true)
    }

    fn registry_versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        let versions = self.index.versions(name)?;
        let allow_incompatible = self.options.allows_incompatible_rust();
        let pin = self.options.pins.get(name);
        Ok(versions
            .into_iter()
            .filter(|entry| match entry.version() {
                Ok(version) => {
                    if let Some(pin) = pin {
                        if bucket_of(&version) == bucket_of(pin) && &version != pin {
                            return false;
                        }
                        if &version == pin {
                            return true;
                        }
                    }
                    let locked = self
                        .locked
                        .get(name)
                        .map(|set| set.contains(&version))
                        .unwrap_or(false);
                    (!entry.yanked || locked) && (allow_incompatible || self.rust_compatible(entry))
                }
                Err(_) => false,
            })
            .collect())
    }

    fn manifest_version(&self, path: &Path) -> Result<Version> {
        Ok(Version::parse(
            &manifest::parse_package(&path.join("Cargo.toml"), &Table::new())?.version,
        )?)
    }

    fn fixed_version(&self, package: &PubPackage) -> Result<Version> {
        match package {
            PubPackage::Root(path) => {
                let pkg = self
                    .locals
                    .get(path)
                    .ok_or_else(|| anyhow!("root not loaded: {}", path.display()))?;
                Ok(Version::parse(&pkg.version)?)
            }
            PubPackage::Local(path) => {
                if let Some(pkg) = self.locals.get(path) {
                    Ok(Version::parse(&pkg.version)?)
                } else {
                    self.manifest_version(path)
                }
            }
            PubPackage::Git { url, rev } => {
                let provider = self.options.git.as_ref().ok_or_else(|| {
                    anyhow!("git dependency without GitSourceProvider: {url}#{rev}")
                })?;
                let version = provider.manifest(url, rev)?;
                self.manifest_version(&version)
            }
            PubPackage::Registry { name, .. } => match self.registry_versions(name)?.first() {
                Some(entry) => entry.version(),
                None => Err(anyhow!("no versions for {name}")),
            },
        }
    }

    fn entry_for(&self, name: &str, version: &Version) -> Result<IndexVersion> {
        self.registry_versions(name)?
            .into_iter()
            .find(|entry| entry.version().ok().as_ref() == Some(version))
            .ok_or_else(|| anyhow!("{name} {version} does not exist in the index"))
    }

    fn dep_package(
        &self,
        dep: &IndexDependency,
        parent_dir: &Path,
    ) -> Result<(PubPackage, Version)> {
        if let Some(path) = &dep.path {
            let raw = Path::new(path);
            let dir = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                parent_dir.join(raw)
            };
            let dir = dir.canonicalize().unwrap_or(dir);
            return Ok((PubPackage::Local(dir.clone()), self.manifest_version(&dir)?));
        }
        if let Some(url) = &dep.git {
            let package = PubPackage::Git {
                url: url.clone(),
                rev: dep.rev.clone().unwrap_or_default(),
            };
            let version = self.fixed_version(&package)?;
            return Ok((package, version));
        }
        let name = dep
            .package
            .as_deref()
            .unwrap_or(&dep.name)
            .to_ascii_lowercase();
        let req = VersionReq::parse(&dep.req)?;
        let buckets = buckets_for_req(&req, self.registry_versions(&name)?);
        let bucket = *buckets
            .first()
            .ok_or_else(|| anyhow!("no bucket for {name}"))?;
        Ok((PubPackage::Registry { name, bucket }, Version::new(0, 0, 0)))
    }

    fn dependencies_of(
        &self,
        deps: &[IndexDependency],
        parent_dir: &Path,
        is_root: bool,
    ) -> Result<DependencyConstraints<PubPackage, VS>> {
        let mut constraints: Vec<(PubPackage, VS)> = Vec::new();
        for dep in deps {
            if dep.optional {
                continue;
            }
            if dep.is_dev() && !is_root {
                continue;
            }
            if let Some(target) = &dep.target
                && !eval_cfg(target, &self.options.platform)
            {
                continue;
            }
            let req = VersionReq::parse(&dep.req)?;
            let range = req_to_ranges(&req)?;

            if dep.path.is_some() || dep.git.is_some() {
                let (package, version) = self.dep_package(dep, parent_dir)?;
                constraints.push((package, Ranges::singleton(version)));
                continue;
            }

            let name = dep
                .package
                .as_deref()
                .unwrap_or(&dep.name)
                .to_ascii_lowercase();
            let available = self.registry_versions(&name)?;
            for bucket in buckets_for_req(&req, available) {
                constraints.push((
                    PubPackage::Registry {
                        name: name.clone(),
                        bucket,
                    },
                    range.clone(),
                ));
            }
        }
        Ok(constraints.into_iter().collect())
    }
}

fn bucket_of(version: &Version) -> (u64, u64) {
    (
        version.major,
        if version.major == 0 { version.minor } else { 0 },
    )
}

fn buckets_for_req(req: &VersionReq, available: Vec<IndexVersion>) -> BTreeSet<(u64, u64)> {
    if req.comparators.is_empty() {
        return available
            .iter()
            .filter_map(|entry| entry.version().ok())
            .map(|version| bucket_of(&version))
            .collect();
    }
    req.comparators
        .iter()
        .map(|comparator| {
            let minor = if comparator.major == 0 {
                comparator.minor.unwrap_or(0)
            } else {
                0
            };
            (comparator.major, minor)
        })
        .collect()
}

fn upper_for(comparator: &semver::Comparator) -> Version {
    let major = comparator.major;
    let minor = comparator.minor.unwrap_or(0);
    let patch = comparator.patch.unwrap_or(0);
    match comparator.op {
        Op::Caret => {
            if major > 0 {
                Version::new(major + 1, 0, 0)
            } else if minor > 0 {
                Version::new(0, minor + 1, 0)
            } else {
                Version::new(0, 0, patch + 1)
            }
        }
        Op::Tilde => {
            if comparator.minor.is_some() {
                Version::new(major, minor + 1, 0)
            } else {
                Version::new(major + 1, 0, 0)
            }
        }
        _ => Version::new(u64::MAX, 0, 0),
    }
}

fn req_to_ranges(req: &VersionReq) -> Result<VS> {
    let mut result = Ranges::full();
    for comparator in &req.comparators {
        let version = Version::new(
            comparator.major,
            comparator.minor.unwrap_or(0),
            comparator.patch.unwrap_or(0),
        );
        let range = match comparator.op {
            Op::Wildcard => Ranges::full(),
            Op::Exact => Ranges::singleton(version),
            Op::Greater => Ranges::strictly_higher_than(version),
            Op::GreaterEq => Ranges::higher_than(version),
            Op::Less => Ranges::strictly_lower_than(version),
            Op::LessEq => Ranges::lower_than(version),
            Op::Caret | Op::Tilde => Ranges::between(version, upper_for(comparator)),
            _ => Ranges::full(),
        };
        result = result.intersection(&range);
    }
    Ok(result)
}

impl<'a> pubgrub::DependencyProvider for Provider<'a> {
    type P = PubPackage;
    type V = Version;
    type VS = VS;
    type Priority = usize;
    type M = String;
    type Err = ResolveError;

    fn prioritize(
        &self,
        _package: &Self::P,
        _range: &Self::VS,
        _statistics: &PackageResolutionStatistics,
    ) -> Self::Priority {
        0
    }

    fn choose_version(
        &self,
        package: &Self::P,
        range: &Self::VS,
    ) -> std::result::Result<Option<Self::V>, ResolveError> {
        match package {
            PubPackage::Registry { name, bucket } => {
                let mut entries: Vec<(Version, bool)> = self
                    .registry_versions(name)?
                    .into_iter()
                    .filter_map(|entry| {
                        let compatible = self.rust_compatible(&entry);
                        entry.version().ok().map(|version| (version, compatible))
                    })
                    .filter(|(version, _)| bucket_of(version) == *bucket && range.contains(version))
                    .collect();
                entries.sort();
                if self.options.incompatible_rust_versions.as_deref() == Some("fallback")
                    && entries.iter().any(|(_, compatible)| *compatible)
                {
                    entries.retain(|(_, compatible)| *compatible);
                }
                let mut versions: Vec<Version> =
                    entries.into_iter().map(|(version, _)| version).collect();
                if let Some(pin) = self.options.pins.get(name)
                    && versions.contains(pin)
                {
                    return Ok(Some(pin.clone()));
                }
                if let Some(locked) = self.locked.get(name)
                    && let Some(preferred) = versions
                        .iter()
                        .rev()
                        .find(|version| locked.contains(*version))
                {
                    return Ok(Some(preferred.clone()));
                }
                Ok(versions.pop())
            }
            PubPackage::Root(_) | PubPackage::Local(_) | PubPackage::Git { .. } => {
                let version = self.fixed_version(package)?;
                Ok(if range.contains(&version) {
                    Some(version)
                } else {
                    None
                })
            }
        }
    }

    fn get_dependencies(
        &self,
        package: &Self::P,
        version: &Self::V,
    ) -> std::result::Result<Dependencies<Self::P, Self::VS, Self::M>, ResolveError> {
        let (deps, parent_dir, is_root) = match package {
            PubPackage::Root(path) => {
                let pkg = self
                    .locals
                    .get(path)
                    .ok_or_else(|| anyhow!("root not loaded"))?;
                (
                    pkg.dependencies
                        .iter()
                        .map(super::convert::dependency_to_index)
                        .collect::<Vec<_>>(),
                    path.clone(),
                    true,
                )
            }
            PubPackage::Local(path) => {
                // Path dependencies outside the workspace are read on demand.
                let parsed;
                let pkg = match self.locals.get(path) {
                    Some(pkg) => pkg,
                    None => {
                        parsed = manifest::parse_package(&path.join("Cargo.toml"), &Table::new())?;
                        &parsed
                    }
                };
                (
                    pkg.dependencies
                        .iter()
                        .map(super::convert::dependency_to_index)
                        .collect::<Vec<_>>(),
                    path.clone(),
                    false,
                )
            }
            PubPackage::Git { url, rev } => {
                let provider = self
                    .options
                    .git
                    .as_ref()
                    .ok_or_else(|| anyhow!("git without provider"))?;
                let dir = provider.manifest(url, rev)?;
                let pkg = manifest::parse_package(&dir.join("Cargo.toml"), &Table::new())?;
                (
                    pkg.dependencies
                        .iter()
                        .map(super::convert::dependency_to_index)
                        .collect::<Vec<_>>(),
                    dir,
                    false,
                )
            }
            PubPackage::Registry { name, .. } => {
                let entry = self.entry_for(name, version)?;
                (entry.deps, PathBuf::new(), false)
            }
        };
        Ok(Dependencies::Available(self.dependencies_of(
            &deps,
            &parent_dir,
            is_root,
        )?))
    }
}

/// Runs pubgrub and returns the chosen versions by crate name.
pub fn solve_assignments(
    workspace: &crate::manifest::Workspace,
    index: &dyn IndexProvider,
    lock: Option<&Lockfile>,
    options: &ResolveOptions,
) -> Result<BTreeMap<String, BTreeSet<Version>>> {
    let root = workspace
        .packages
        .first()
        .map(|package| crate::resolver::convert::canonical(&package.manifest_dir))
        .ok_or_else(|| anyhow!("workspace without packages"))?;
    let locals = workspace
        .packages
        .iter()
        .map(|package| {
            (
                crate::resolver::convert::canonical(&package.manifest_dir),
                package.clone(),
            )
        })
        .collect();
    let locked = lock
        .map(|lock| {
            lock.packages
                .keys()
                .filter_map(|key| {
                    let mut parts = key.split_whitespace();
                    let name = parts.next()?;
                    let version = Version::parse(parts.next()?).ok()?;
                    Some((name.to_owned(), BTreeSet::from([version])))
                })
                .fold(BTreeMap::new(), |mut map, (name, versions)| {
                    map.entry(name)
                        .or_insert_with(BTreeSet::new)
                        .extend(versions);
                    map
                })
        })
        .unwrap_or_default();

    let provider = Provider {
        index,
        options,
        locked,
        root: root.clone(),
        locals,
    };
    let root_package = PubPackage::Root(root);
    let root_version =
        Version::parse(&workspace.packages[0].version).unwrap_or(Version::new(0, 0, 0));
    let solution = match resolve(&provider, root_package, root_version) {
        Ok(solution) => solution,
        Err(PubGrubError::NoSolution(mut tree)) => {
            tree.collapse_no_versions();
            return Err(anyhow!(
                "pubgrub found no solution:\n{}",
                DefaultStringReporter::report(&tree)
            ));
        }
        Err(PubGrubError::ErrorRetrievingDependencies {
            package,
            version,
            source,
        }) => {
            return Err(anyhow!(
                "pubgrub failed: retrieving dependencies of {package} {version} failed: {source}"
            ));
        }
        Err(error) => return Err(anyhow!("pubgrub failed: {error}")),
    };

    let mut assignments: BTreeMap<String, BTreeSet<Version>> = BTreeMap::new();
    for (package, version) in solution.iter() {
        if let PubPackage::Registry { name, .. } = package {
            assignments
                .entry(name.clone())
                .or_default()
                .insert(version.clone());
        }
    }
    Ok(assignments)
}
