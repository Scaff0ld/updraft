//! Resolution engine.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};
use semver::{Version, VersionReq};
use toml_edit::Table;

use crate::{
    index::{IndexDependency, IndexProvider, IndexVersion},
    lockfile::Lockfile,
    manifest::{self, Package},
    platform::eval_cfg,
};

use super::{
    convert::{canonical, dependency_key, dependency_to_index, synthetic_version},
    features::{split_feature, uses_dep_syntax},
    types::{
        PackageId, PackageKey, Resolve, ResolveOptions, ResolvedEdge, ResolvedNode, SourceId,
        UNRESOLVED,
    },
};

#[derive(Clone, Debug)]
pub(crate) struct Requirement {
    key: PackageKey,
    name: String,
    req: VersionReq,
    features: Vec<String>,
    default_features: bool,
    optional: bool,
    target: Option<String>,
    artifact: Vec<String>,
    artifact_lib: bool,
    artifact_target: Option<String>,
    host: bool,
    kind: String,
    from: PackageKey,
    alias: String,
}

#[derive(Clone, Debug)]
struct LocalPackage {
    id: PackageId,
    version: IndexVersion,
    dir: PathBuf,
}

#[derive(Clone, Debug)]
struct Activation {
    id: PackageId,
    version: IndexVersion,
    manifest_dir: Option<PathBuf>,
    features: BTreeSet<String>,
    edges: BTreeMap<String, ResolvedEdge>,
    host: bool,
    kind: String,
    is_root: bool,
    optional_active: BTreeSet<String>,
    optional_queued: BTreeSet<String>,
    dep_features: BTreeMap<String, BTreeSet<String>>,
}

impl Activation {
    fn matches(&self, requirement: &Requirement) -> bool {
        self.version
            .version()
            .map(|version| requirement.req.matches(&version))
            .unwrap_or(false)
    }
}

#[derive(Clone)]
struct Candidate {
    version: IndexVersion,
    id: PackageId,
    manifest_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct Snapshot {
    activated: BTreeMap<PackageKey, Activation>,
    pending: VecDeque<Requirement>,
    local: BTreeMap<PathBuf, LocalPackage>,
    failed: BTreeSet<(String, Version, String)>,
}

pub(crate) struct Solver<'a> {
    index: &'a dyn IndexProvider,
    opts: &'a ResolveOptions,
    index_url: String,
    locked: BTreeMap<String, BTreeSet<Version>>,
    roots: BTreeSet<PathBuf>,
    local: BTreeMap<PathBuf, LocalPackage>,
    activated: BTreeMap<PackageKey, Activation>,
    pending: VecDeque<Requirement>,
    next_slot: u32,
    failed: BTreeSet<(String, Version, String)>,
    steps: usize,
    fatal: bool,
}

/// Safety cap: a resolver that doesn't converge should fail with a useful
/// message, not consume CPU indefinitely.
const MAX_STEPS: usize = 200_000;

/// Semver compatibility bucket: `0.14.x` is its own bucket, `1.x` another.
/// Two requirements in the same bucket must resolve to a single version.
fn req_bucket(req: &VersionReq) -> Option<(u64, u64)> {
    let comparator = req.comparators.first()?;
    let minor = if comparator.major == 0 {
        comparator.minor.unwrap_or(0)
    } else {
        0
    };
    Some((comparator.major, minor))
}

fn version_bucket(version: &Version) -> Option<(u64, u64)> {
    Some((
        version.major,
        if version.major == 0 { version.minor } else { 0 },
    ))
}

fn trace(message: impl std::fmt::Display) {
    if std::env::var_os("UPDRAFT_DEBUG").is_some() {
        eprintln!("[updraft:resolver] {message}");
    }
}

impl<'a> Solver<'a> {
    pub(crate) fn new(
        index: &'a dyn IndexProvider,
        options: &'a ResolveOptions,
        lock: Option<&Lockfile>,
    ) -> Self {
        let mut locked: BTreeMap<String, BTreeSet<Version>> = BTreeMap::new();
        if let Some(lock) = lock {
            for key in lock.packages.keys() {
                let mut parts = key.split_whitespace();
                if let (Some(name), Some(version)) = (parts.next(), parts.next())
                    && let Ok(version) = Version::parse(version)
                {
                    locked.entry(name.to_owned()).or_default().insert(version);
                }
            }
        }
        Self {
            index,
            opts: options,
            index_url: options.index.clone(),
            locked,
            roots: BTreeSet::new(),
            local: BTreeMap::new(),
            activated: BTreeMap::new(),
            pending: VecDeque::new(),
            next_slot: 0,
            failed: BTreeSet::new(),
            steps: 0,
            fatal: false,
        }
    }

    pub(crate) fn add_root(&mut self, package: &Package) -> Result<()> {
        let dir = canonical(&package.manifest_dir);
        self.roots.insert(dir.clone());
        self.insert_local(package, true);
        let candidate = self.local_candidate(&dir)?;
        let key = PackageKey::Local(dir.clone());
        // CLI features only apply to the packages the build selected.
        let applies = self
            .opts
            .feature_packages
            .as_ref()
            .map(|packages| packages.contains(&package.name))
            .unwrap_or(true);
        let mut features: Vec<String> = if applies {
            self.opts.forced_features.iter().cloned().collect()
        } else {
            Vec::new()
        };
        if applies && self.opts.all_features {
            features.extend(package.features.keys().cloned());
        }
        features.sort();
        features.dedup();
        let default_features = !self.opts.no_default_features;
        self.activate(
            &Requirement {
                key: key.clone(),
                name: package.name.clone(),
                req: VersionReq::STAR,
                features,
                default_features,
                optional: false,
                target: None,
                artifact: Vec::new(),
                artifact_lib: false,
                artifact_target: None,
                host: false,
                kind: "normal".into(),
                from: key.clone(),
                alias: package.name.clone(),
            },
            &key,
            candidate,
        )
    }

    fn insert_local(&mut self, package: &Package, is_root: bool) -> LocalPackage {
        let dir = canonical(&package.manifest_dir);
        let source = if is_root {
            SourceId::Workspace(dir.clone())
        } else {
            SourceId::Path(dir.clone())
        };
        let version = Version::parse(&package.version).unwrap_or(Version::new(0, 0, 0));
        let mut version_entry = synthetic_version(&package.name, &package.version);
        version_entry.deps = package
            .dependencies
            .iter()
            .map(dependency_to_index)
            .collect();
        version_entry.features = package.features.clone();
        let local = LocalPackage {
            id: PackageId {
                name: package.name.clone(),
                version,
                source,
            },
            version: version_entry,
            dir: dir.clone(),
        };
        self.local.insert(dir, local.clone());
        local
    }

    fn ensure_local(&mut self, dir: &Path, is_root: bool) -> Result<()> {
        if self.local.contains_key(dir) {
            return Ok(());
        }
        let manifest = dir.join("Cargo.toml");
        let package = manifest::parse_package(&manifest, &Table::new())
            .with_context(|| format!("loading local dependency {}", dir.display()))?;
        self.insert_local(&package, is_root);
        Ok(())
    }

    fn local_candidate(&self, dir: &Path) -> Result<Candidate> {
        let local = self
            .local
            .get(dir)
            .ok_or_else(|| anyhow!("local package not loaded: {}", dir.display()))?;
        Ok(Candidate {
            version: local.version.clone(),
            id: local.id.clone(),
            manifest_dir: Some(local.dir.clone()),
        })
    }

    fn candidates(
        &mut self,
        requirement: &Requirement,
        key: &PackageKey,
    ) -> Result<Vec<Candidate>> {
        match key {
            PackageKey::Local(dir) => Ok(vec![self.local_candidate(dir)?]),
            PackageKey::Git { url, rev } => {
                let provider = self.opts.git.as_ref().ok_or_else(|| {
                    anyhow!("git dependency {url}#{rev} without GitSourceProvider")
                })?;
                let dir = provider.manifest(url, rev)?;
                let package = manifest::parse_package(&dir.join("Cargo.toml"), &Table::new())?;
                let version = Version::parse(&package.version).unwrap_or(Version::new(0, 0, 0));
                let mut entry = synthetic_version(&package.name, &package.version);
                entry.deps = package
                    .dependencies
                    .iter()
                    .map(dependency_to_index)
                    .collect();
                entry.features = package.features.clone();
                Ok(vec![Candidate {
                    version: entry,
                    id: PackageId {
                        name: package.name,
                        version,
                        source: SourceId::Git {
                            url: url.clone(),
                            rev: rev.clone(),
                        },
                    },
                    manifest_dir: Some(dir),
                }])
            }
            PackageKey::Registry { name, .. } => {
                // A patch only applies when its version satisfies the
                // requirement; otherwise Cargo falls back to the registry.
                if let Some(package) = self.opts.patches.get(name) {
                    let patched = Version::parse(&package.version).unwrap_or(Version::new(0, 0, 0));
                    if requirement.req.matches(&patched) {
                        self.insert_local(package, false);
                        return Ok(vec![self.local_candidate(&package.manifest_dir)?]);
                    }
                }
                let entries = match self.index.versions(name) {
                    Ok(entries) => entries,
                    Err(error) => {
                        self.fatal = true;
                        return Err(error);
                    }
                };
                let allowed = self.opts.assignments.get(name);
                let mut versions: Vec<(Version, IndexVersion)> = entries
                    .into_iter()
                    .filter_map(|version| {
                        let parsed = version.version().ok()?;
                        if !requirement.req.matches(&parsed) {
                            return None;
                        }
                        if let Some(selected) = allowed
                            && !selected.contains(&parsed)
                        {
                            return None;
                        }
                        if version.yanked
                            && !self
                                .locked
                                .get(name)
                                .map(|set| set.contains(&parsed))
                                .unwrap_or(false)
                        {
                            return None;
                        }
                        Some((parsed, version))
                    })
                    .collect();
                let rust_mode = self.opts.incompatible_rust_versions.as_deref();
                let incompatible = |entry: &IndexVersion| {
                    entry
                        .rust_version
                        .as_ref()
                        .and_then(|value| crate::platform::parse_loose_version(value))
                        .map(|minimum| minimum > self.opts.platform.rust_version)
                        .unwrap_or(false)
                };
                if rust_mode != Some("allow") && rust_mode != Some("fallback") {
                    versions.retain(|(_, entry)| !incompatible(entry));
                }
                versions.sort_by(|a, b| b.0.cmp(&a.0));
                if rust_mode == Some("fallback") {
                    versions.sort_by_key(|(version, entry)| {
                        (
                            incompatible(entry),
                            !self
                                .locked
                                .get(name)
                                .map(|set| set.contains(version))
                                .unwrap_or(false),
                        )
                    });
                } else if let Some(locked) = self.locked.get(name) {
                    versions.sort_by_key(|(version, _)| !locked.contains(version));
                }
                Ok(versions
                    .into_iter()
                    .map(|(version, entry)| Candidate {
                        id: PackageId {
                            name: entry.name.clone(),
                            version,
                            source: SourceId::Registry {
                                index: self.index_url.clone(),
                            },
                        },
                        version: entry,
                        manifest_dir: None,
                    })
                    .collect())
            }
        }
    }

    fn activate(
        &mut self,
        requirement: &Requirement,
        key: &PackageKey,
        candidate: Candidate,
    ) -> Result<()> {
        trace(format!(
            "activating {} {}",
            requirement.name, candidate.version.vers
        ));
        let is_root = matches!(key, PackageKey::Local(dir) if self.roots.contains(dir));
        let activation = Activation {
            id: candidate.id.clone(),
            version: candidate.version.clone(),
            manifest_dir: candidate.manifest_dir.clone(),
            features: BTreeSet::new(),
            edges: BTreeMap::new(),
            host: requirement.host,
            kind: requirement.kind.clone(),
            is_root,
            optional_active: BTreeSet::new(),
            optional_queued: BTreeSet::new(),
            dep_features: BTreeMap::new(),
        };
        self.activated.insert(key.clone(), activation);
        self.add_features(key, &requirement.features, requirement.default_features)?;
        self.queue_normal_deps(key)?;
        Ok(())
    }

    fn add_features(&mut self, key: &PackageKey, features: &[String], default: bool) -> Result<()> {
        {
            let activation = self
                .activated
                .get_mut(key)
                .ok_or_else(|| anyhow!("package not activated"))?;
            if default {
                activation.features.insert("default".into());
            }
            for feature in features {
                activation.features.insert(feature.clone());
            }

            let dependencies = activation.version.deps.clone();
            let mut changed = true;
            while changed {
                changed = false;
                let enabled: Vec<String> = activation.features.iter().cloned().collect();
                let definitions = activation.version.feature_definitions();
                for feature in enabled {
                    let Some(values) = definitions.get(&feature) else {
                        continue;
                    };
                    for value in values {
                        if let Some(dep) = value.strip_prefix("dep:") {
                            if activation.optional_active.insert(dep.to_owned()) {
                                changed = true;
                            }
                        } else if let Some((dep, feature)) = split_feature(value) {
                            let weak = value.contains("?/");
                            if !weak || activation.optional_active.contains(&dep) {
                                activation.optional_active.insert(dep.clone());
                                if activation
                                    .dep_features
                                    .entry(dep)
                                    .or_default()
                                    .insert(feature.clone())
                                {
                                    changed = true;
                                }
                            }
                        } else if definitions.contains_key(value) {
                            if activation.features.insert(value.clone()) {
                                changed = true;
                            }
                        } else if dependencies.iter().any(|dep| {
                            dep.optional
                                && dep.name == *value
                                && !uses_dep_syntax(&definitions, value)
                        }) {
                            if activation.optional_active.insert(value.clone()) {
                                changed = true;
                            }
                            if activation.features.insert(value.clone()) {
                                changed = true;
                            }
                        }
                    }
                }

                for dep in &dependencies {
                    if !dep.optional || uses_dep_syntax(&definitions, &dep.name) {
                        continue;
                    }
                    if activation.features.contains(&dep.name)
                        && activation.optional_active.insert(dep.name.clone())
                    {
                        changed = true;
                    }
                }
            }
        }

        let to_queue: Vec<(String, BTreeSet<String>)> = {
            let activation = self.activated.get(key).unwrap();
            activation
                .optional_active
                .iter()
                .filter(|name| !activation.optional_queued.contains(*name))
                .map(|name| {
                    (
                        name.clone(),
                        activation
                            .dep_features
                            .get(name)
                            .cloned()
                            .unwrap_or_default(),
                    )
                })
                .collect()
        };

        for (name, features) in to_queue {
            self.activated
                .get_mut(key)
                .unwrap()
                .optional_queued
                .insert(name.clone());
            let dep = self
                .activated
                .get(key)
                .unwrap()
                .version
                .deps
                .iter()
                .find(|candidate| {
                    candidate.name == name || candidate.package.as_deref() == Some(&name)
                })
                .cloned();
            if let Some(dep) = dep {
                self.enqueue_dep(key, &dep, features)?;
            }
        }
        Ok(())
    }

    fn queue_normal_deps(&mut self, key: &PackageKey) -> Result<()> {
        let activation = self.activated.get(key).unwrap();
        let deps = activation.version.deps.clone();
        let is_root = activation.is_root;
        for dep in deps {
            if dep.is_dev() && !is_root {
                continue;
            }
            if dep.optional {
                continue;
            }
            if let Some(target) = &dep.target
                && !self.opts.include_inactive_targets
                && !eval_cfg(target, &self.opts.platform)
            {
                continue;
            }
            self.enqueue_dep(key, &dep, BTreeSet::new())?;
        }
        Ok(())
    }

    fn enqueue_dep(
        &mut self,
        from: &PackageKey,
        dep: &IndexDependency,
        features: BTreeSet<String>,
    ) -> Result<()> {
        let parent_dir = self
            .activated
            .get(from)
            .and_then(|activation| activation.manifest_dir.clone())
            .unwrap_or_default();
        if let Some(target) = &dep.target
            && !self.opts.include_inactive_targets
            && !eval_cfg(target, &self.opts.platform)
        {
            return Ok(());
        }
        let (key, local_dir) = dependency_key(dep, &parent_dir)?;
        if let Some(dir) = &local_dir {
            self.ensure_local(dir, false)?;
        }
        let host = dep.is_build()
            || self
                .activated
                .get(from)
                .map(|activation| activation.host)
                .unwrap_or(false);
        let name = dep.package.clone().unwrap_or_else(|| dep.name.clone());
        let mut all_features: Vec<String> = features.into_iter().collect();
        for feature in &dep.features {
            if !all_features.contains(feature) {
                all_features.push(feature.clone());
            }
        }
        let req = VersionReq::parse(&dep.req)
            .with_context(|| format!("invalid req for `{name}`: {}", dep.req))?;
        let kind = if dep.is_build() {
            "build"
        } else if dep.is_dev() {
            "dev"
        } else {
            "normal"
        };
        self.pending.push_back(Requirement {
            key,
            name,
            req,
            features: all_features,
            default_features: dep.default_features,
            optional: dep.optional,
            target: dep.target.clone(),
            artifact: dep.artifact.clone(),
            artifact_lib: dep.artifact_lib,
            artifact_target: dep.artifact_target.clone(),
            host,
            kind: kind.into(),
            from: from.clone(),
            alias: dep.name.clone(),
        });
        Ok(())
    }

    fn record_edge(&mut self, requirement: &Requirement, key: &PackageKey) {
        let dep_id = self
            .activated
            .get(key)
            .map(|activation| activation.id.clone());
        let Some(dep_id) = dep_id else { return };
        if let Some(from) = self.activated.get_mut(&requirement.from) {
            from.edges.insert(
                requirement.alias.clone(),
                ResolvedEdge {
                    package: dep_id,
                    host: requirement.host,
                    kind: requirement.kind.clone(),
                    features: requirement.features.iter().cloned().collect(),
                    default_features: requirement.default_features,
                    optional: requirement.optional,
                    target: requirement.target.clone(),
                    artifact: requirement.artifact.clone(),
                    artifact_lib: requirement.artifact_lib,
                    artifact_target: requirement.artifact_target.clone(),
                },
            );
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            activated: self.activated.clone(),
            pending: self.pending.clone(),
            local: self.local.clone(),
            failed: self.failed.clone(),
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.activated = snapshot.activated;
        self.pending = snapshot.pending;
        self.local = snapshot.local;
        self.failed = snapshot.failed;
    }

    pub(crate) fn solve(&mut self) -> Result<()> {
        while let Some(requirement) = self.pending.pop_front() {
            self.steps += 1;
            if self.steps.is_multiple_of(500) {
                trace(format!(
                    "step {}: {} {} (source {})",
                    self.steps, requirement.name, requirement.req, requirement.alias
                ));
            }
            if self.steps > MAX_STEPS {
                return Err(anyhow!(
                    "resolver did not converge after {MAX_STEPS} steps; last req: `{} {}` (source `{}`)",
                    requirement.name,
                    requirement.req,
                    requirement.alias
                ));
            }
            let key = match &requirement.key {
                PackageKey::Registry { name, slot } if *slot == UNRESOLVED => {
                    let existing = self
                        .activated
                        .iter()
                        .find_map(|(candidate_key, activation)| match candidate_key {
                            PackageKey::Registry {
                                name: existing_name,
                                ..
                            } if existing_name == name && activation.matches(&requirement) => {
                                Some(candidate_key.clone())
                            }
                            _ => None,
                        });
                    match existing {
                        Some(found) => found,
                        None => {
                            let bucket = req_bucket(&requirement.req);
                            let conflicting_same_bucket =
                                self.activated.iter().any(|(candidate_key, activation)| {
                                    match candidate_key {
                                        PackageKey::Registry {
                                            name: existing_name,
                                            ..
                                        } if existing_name == name => activation
                                            .version
                                            .version()
                                            .ok()
                                            .and_then(|version| version_bucket(&version))
                                            .zip(bucket)
                                            .map(|(a, b)| a == b)
                                            .unwrap_or(false),
                                        _ => false,
                                    }
                                });
                            if conflicting_same_bucket {
                                trace(format!(
                                    "UNIFICATION CONFLICT: `{} {}` ({bucket:?})",
                                    requirement.name, requirement.req
                                ));
                                return Err(anyhow!(
                                    "`{} {}` must be unified with an already activated version in the same semver bucket",
                                    requirement.name,
                                    requirement.req
                                ));
                            }
                            let slot = self.next_slot;
                            self.next_slot += 1;
                            PackageKey::Registry {
                                name: name.clone(),
                                slot,
                            }
                        }
                    }
                }
                _ => requirement.key.clone(),
            };

            if let Some(existing) = self.activated.get(&key) {
                if !existing.matches(&requirement) {
                    trace(format!(
                        "CONFLICT: `{} {}` vs activated {} (source `{}`)",
                        requirement.name, requirement.req, existing.id.version, requirement.alias
                    ));
                    return Err(anyhow!(
                        "conflict: `{}` requires {} {}, but {} is activated",
                        requirement.alias,
                        requirement.name,
                        requirement.req,
                        existing.id.version
                    ));
                }
                self.record_edge(&requirement, &key);
                self.add_features(&key, &requirement.features, requirement.default_features)?;
                continue;
            }

            let candidates = self.candidates(&requirement, &key)?;
            if candidates.is_empty() {
                trace(format!(
                    "NO CANDIDATES: `{} {}` (source `{}`)",
                    requirement.name, requirement.req, requirement.alias
                ));
                return Err(anyhow!(
                    "no candidates for `{} {}` (required by `{}`)",
                    requirement.name,
                    requirement.req,
                    requirement.alias
                ));
            }

            let mut last_error = None;
            for candidate in candidates {
                let candidate_key = candidate.version.version().ok().map(|version| {
                    (
                        requirement.name.clone(),
                        version,
                        requirement.req.to_string(),
                    )
                });
                if let Some(fingerprint) = &candidate_key
                    && self.failed.contains(fingerprint)
                {
                    last_error = Some(anyhow!(
                        "candidate `{} {}` already discarded in this branch",
                        requirement.name,
                        candidate.version.vers
                    ));
                    continue;
                }
                let snapshot = self.snapshot();
                let outcome = self.activate(&requirement, &key, candidate).and_then(|()| {
                    self.record_edge(&requirement, &key);
                    self.solve()
                });
                match outcome {
                    Ok(()) => return Ok(()),
                    Err(error) => {
                        trace(format!("FAILED to activate {}: {error}", requirement.name));
                        if self.fatal {
                            return Err(error);
                        }
                        last_error = Some(error);
                        self.restore(snapshot);
                        if let Some(fingerprint) = candidate_key {
                            self.failed.insert(fingerprint);
                        }
                    }
                }
            }
            return Err(last_error.unwrap_or_else(|| anyhow!("resolution failed")));
        }
        Ok(())
    }

    pub(crate) fn finish(&self) -> Result<Resolve> {
        let mut nodes = BTreeMap::new();
        let mut root = None;
        for (key, activation) in &self.activated {
            let node = ResolvedNode {
                id: activation.id.clone(),
                features: activation.features.clone(),
                host_features: BTreeSet::new(),
                dependencies: activation.edges.clone(),
                checksum: activation.version.cksum.clone(),
                feature_map: activation.version.feature_definitions(),
            };
            if root.is_none() && matches!(key, PackageKey::Local(dir) if self.roots.contains(dir)) {
                root = Some(activation.id.clone());
            }
            nodes.insert(activation.id.clone(), node);
        }
        Ok(Resolve {
            root: root.ok_or_else(|| anyhow!("workspace without packages"))?,
            nodes,
        })
    }
}
