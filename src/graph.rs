//! Compilation unit graph.
//!
//! A "unit" is not a crate: it is `(crate, target, profile, features,
//! platform, host/target)`. The same crate appears twice if it has a
//! proc macro (host) and a library (target), or if two incompatible versions
//! coexist in the graph.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use anyhow::{Result, anyhow, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use toml_edit::Table;

use crate::{
    manifest::{TargetDef, TargetKind, parse_package},
    resolver::{
        FeatureOptions, FeatureRequest, PackageId, Resolve, ResolvedFeatures, resolve_features,
    },
};

pub type UnitId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum UnitKind {
    Lib,
    Bin,
    ProcMacro,
    BuildScript,
    Example,
    Test,
    Bench,
}

#[derive(Debug, Clone, Copy)]
pub struct TargetSelection {
    pub lib: bool,
    pub bins: bool,
    pub examples: bool,
    pub tests: bool,
    pub benches: bool,
}

impl Default for TargetSelection {
    fn default() -> Self {
        Self {
            lib: true,
            bins: true,
            examples: false,
            tests: false,
            benches: false,
        }
    }
}

impl TargetSelection {
    pub fn all() -> Self {
        Self {
            lib: true,
            bins: true,
            examples: true,
            tests: true,
            benches: true,
        }
    }

    pub fn any_executable(&self) -> bool {
        self.bins || self.examples || self.tests || self.benches
    }
}

/// Optional per-target name filters (`--bin <NAME>`, `--example <NAME>`, etc.)
/// and fine-grained test harness selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetNameFilter {
    pub bins: Vec<String>,
    pub examples: Vec<String>,
    pub tests: Vec<String>,
    pub benches: Vec<String>,
    pub explicit_unit_tests: bool,
    pub unit_test_lib: bool,
    pub unit_test_all_bins: bool,
    pub unit_test_bins: Vec<String>,
}

impl TargetNameFilter {
    pub fn has_any_names(&self) -> bool {
        !self.bins.is_empty()
            || !self.examples.is_empty()
            || !self.tests.is_empty()
            || !self.benches.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CompileMode {
    Build,
    Check,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unit {
    pub id: UnitId,
    pub package: PackageId,
    pub kind: UnitKind,
    pub mode: CompileMode,
    pub host: bool,
    pub profile: String,
    pub features: BTreeSet<String>,
    pub edition: String,
    pub src_dir: PathBuf,
    pub src_path: PathBuf,
    pub crate_name: String,
    #[serde(default)]
    pub target_name: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub crate_types: Vec<String>,
    #[serde(default = "default_true")]
    pub harness: bool,
    #[serde(default)]
    pub artifact: Option<String>,
    #[serde(default)]
    pub artifact_alias: Option<String>,
    #[serde(default)]
    pub lints: Vec<String>,
    pub deps: BTreeMap<String, UnitId>,
    #[serde(default)]
    pub metadata_deps: Vec<UnitId>,
    pub build_script: Option<UnitId>,
    pub external: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct UnitGraph {
    pub units: Vec<Unit>,
    pub roots: Vec<UnitId>,
}

/// Provider of the sources of a resolved crate. The registry fetcher
/// implements it; tests use an in-memory one.
pub trait SourceProvider: Sync {
    fn source(&self, package: &PackageId) -> Result<(PathBuf, Vec<TargetDef>)>;
}

/// Downloads and unpacks registry crates concurrently. Failures are left for
/// the lazy path in [`Builder::source`], so an offline build still succeeds
/// when only the packages it actually needs are cached.
fn prefetch_sources(
    resolve: &Resolve,
    provider: &dyn SourceProvider,
) -> BTreeMap<PackageId, (PathBuf, Vec<TargetDef>)> {
    resolve
        .nodes
        .par_iter()
        .filter_map(|(package, _)| {
            let source = provider.source(package).ok()?;
            Some((package.clone(), source))
        })
        .collect()
}

/// Extra discriminator for artifact units (normal units use `None`).
type ArtifactKey = Option<(String, String)>; // (artifact spec, alias)
type UnitKey = (PackageId, UnitKind, bool, String, CompileMode, ArtifactKey);

struct Builder<'a> {
    resolve: &'a Resolve,
    provider: &'a dyn SourceProvider,
    graph: UnitGraph,
    memo: BTreeMap<UnitKey, UnitId>,
    visiting: BTreeSet<UnitKey>,
    sources: BTreeMap<PackageId, (PathBuf, Vec<TargetDef>)>,
    profile: String,
    mode: CompileMode,
    selection: TargetSelection,
    filter: TargetNameFilter,
    feature_request: Option<&'a FeatureRequest>,
    features: Option<ResolvedFeatures>,
}

pub fn build_graph(
    resolve: &Resolve,
    provider: &dyn SourceProvider,
    profile: &str,
    mode: CompileMode,
) -> Result<UnitGraph> {
    build_graph_with(resolve, provider, profile, mode, TargetSelection::default())
}

pub fn build_graph_with(
    resolve: &Resolve,
    provider: &dyn SourceProvider,
    profile: &str,
    mode: CompileMode,
    selection: TargetSelection,
) -> Result<UnitGraph> {
    build_graph_for(
        resolve,
        provider,
        profile,
        mode,
        selection,
        std::slice::from_ref(&resolve.root),
    )
}

/// Builds a graph rooted at several packages (`--workspace`, `-p`).
pub fn build_graph_for(
    resolve: &Resolve,
    provider: &dyn SourceProvider,
    profile: &str,
    mode: CompileMode,
    selection: TargetSelection,
    roots: &[PackageId],
) -> Result<UnitGraph> {
    build_graph_filtered(
        resolve,
        provider,
        profile,
        mode,
        selection,
        &TargetNameFilter::default(),
        roots,
    )
}

/// Builds a graph rooted at several packages with per-target name filters.
pub fn build_graph_filtered(
    resolve: &Resolve,
    provider: &dyn SourceProvider,
    profile: &str,
    mode: CompileMode,
    selection: TargetSelection,
    filter: &TargetNameFilter,
    roots: &[PackageId],
) -> Result<UnitGraph> {
    build_graph_filtered_with_features(
        resolve, provider, profile, mode, selection, filter, roots, None,
    )
}

/// Like [`build_graph_filtered`], but using the narrowed feature sets from the
/// feature resolver (resolver v2/v3) instead of the resolver's union.
#[allow(clippy::too_many_arguments)]
pub fn build_graph_filtered_with_features<'a>(
    resolve: &'a Resolve,
    provider: &'a dyn SourceProvider,
    profile: &str,
    mode: CompileMode,
    selection: TargetSelection,
    filter: &TargetNameFilter,
    roots: &[PackageId],
    feature_request: Option<&'a FeatureRequest>,
) -> Result<UnitGraph> {
    let mut builder = Builder {
        resolve,
        provider,
        graph: UnitGraph::default(),
        memo: BTreeMap::new(),
        visiting: BTreeSet::new(),
        sources: prefetch_sources(resolve, provider),
        profile: profile.to_owned(),
        mode,
        selection,
        filter: filter.clone(),
        feature_request,
        features: None,
    };
    builder.build(roots)
}

impl<'a> Builder<'a> {
    fn source(&mut self, package: &PackageId) -> Result<(PathBuf, Vec<TargetDef>)> {
        if let Some(cached) = self.sources.get(package) {
            return Ok(cached.clone());
        }
        let source = self.provider.source(package)?;
        self.sources.insert(package.clone(), source.clone());
        Ok(source)
    }

    fn build(&mut self, packages: &[PackageId]) -> Result<UnitGraph> {
        // The feature pass runs here, where the target metadata of every
        // resolved package is already available (needed to tell proc-macros
        // apart from normal dependencies).
        if let Some(request) = self.feature_request
            && request.resolver >= 2
        {
            let proc_macros: BTreeSet<PackageId> = self
                .sources
                .iter()
                .filter(|(_, (_, targets))| {
                    targets
                        .iter()
                        .any(|target| target.kind == TargetKind::Lib && target.proc_macro)
                })
                .map(|(id, _)| id.clone())
                .collect();
            let options = FeatureOptions {
                resolver: request.resolver,
                has_dev_units: request.has_dev_units,
                forced_features: request.forced_features.clone(),
                all_features: request.all_features,
                no_default_features: request.no_default_features,
                platform: &request.platform,
                proc_macros: &proc_macros,
            };
            self.features = Some(resolve_features(self.resolve, packages, &options));
        }

        let mut roots = Vec::new();
        for root in packages {
            let (root_dir, mut targets) = self.source(root)?;
            let orig_len = targets.len();
            let synth_lib_test = if self.filter.explicit_unit_tests {
                self.filter.unit_test_lib || (self.selection.tests && self.filter.tests.is_empty())
            } else {
                self.selection.tests
            };
            let synth_bin_test = |name: &str| {
                if self.filter.explicit_unit_tests {
                    self.filter.unit_test_all_bins
                        || self.filter.unit_test_bins.iter().any(|n| n == name)
                        || (self.selection.tests && self.filter.tests.is_empty())
                } else {
                    self.selection.tests
                }
            };
            let mut extra = Vec::new();
            let mut synthesized_executables = Vec::new();
            for target in &targets {
                match target.kind {
                    TargetKind::Lib if !target.proc_macro => {
                        if synth_lib_test && target.test {
                            extra.push(target.derived(TargetKind::Test));
                            synthesized_executables.push((UnitKind::Test, target.name.clone()));
                        }
                        if target.bench
                            && (self.selection.benches
                                || self.filter.benches.iter().any(|n| n == &target.name))
                        {
                            extra.push(target.derived(TargetKind::Bench));
                            synthesized_executables.push((UnitKind::Bench, target.name.clone()));
                        }
                    }
                    TargetKind::Bin if synth_bin_test(&target.name) && target.test => {
                        extra.push(target.derived(TargetKind::Test));
                        synthesized_executables.push((UnitKind::Test, target.name.clone()));
                    }
                    _ => {}
                }
            }
            if !extra.is_empty() {
                targets.extend(extra);
                self.sources
                    .insert(root.clone(), (root_dir, targets.clone()));
            }
            let mut lib = None;
            let mut executable_targets = synthesized_executables;
            let enabled_features = self
                .resolve
                .nodes
                .get(root)
                .map(|node| node.features.clone())
                .unwrap_or_default();
            for target in &targets[..orig_len] {
                let kind = match target.kind {
                    TargetKind::Lib if !target.proc_macro => {
                        lib = Some(target.name.clone());
                        continue;
                    }
                    TargetKind::Bin
                        if self.selection.bins
                            || self.filter.bins.iter().any(|n| n == &target.name) =>
                    {
                        UnitKind::Bin
                    }
                    TargetKind::Example
                        if self.selection.examples
                            || self.filter.examples.iter().any(|n| n == &target.name) =>
                    {
                        UnitKind::Example
                    }
                    TargetKind::Test
                        if (target.test
                            && self.selection.tests
                            && self.filter.tests.is_empty())
                            || self.filter.tests.iter().any(|n| n == &target.name) =>
                    {
                        UnitKind::Test
                    }
                    TargetKind::Bench
                        if (target.bench
                            && self.selection.benches
                            && self.filter.benches.is_empty())
                            || self.filter.benches.iter().any(|n| n == &target.name) =>
                    {
                        UnitKind::Bench
                    }
                    _ => continue,
                };
                // `required-features`: skip the target when the features are
                // not enabled, unless it was named explicitly.
                if !target.required_features.is_empty()
                    && !target
                        .required_features
                        .iter()
                        .all(|feature| enabled_features.contains(feature))
                {
                    if explicitly_requested(kind, &target.name, &self.filter) {
                        bail!(
                            "target `{}` in package `{}` requires the features: {}",
                            target.name,
                            root.name,
                            target
                                .required_features
                                .iter()
                                .map(|feature| format!("`{feature}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    continue;
                }
                executable_targets.push((kind, target.name.clone()));
            }

            for (kind, name) in executable_targets {
                roots.push(self.ensure_unit(root, kind, false, &name, false, None)?);
            }
            if self.selection.lib
                && let Some(name) = lib
            {
                roots.push(self.ensure_unit(root, UnitKind::Lib, false, &name, false, None)?);
            }
        }
        if roots.is_empty() {
            bail!("the selected packages have no selected targets");
        }
        self.graph.roots = roots;
        Ok(std::mem::take(&mut self.graph))
    }

    fn ensure_unit(
        &mut self,
        package: &PackageId,
        kind: UnitKind,
        host: bool,
        target_name: &str,
        in_build_closure: bool,
        artifact: Option<(String, String, String)>,
    ) -> Result<UnitId> {
        let mode = if self.mode == CompileMode::Check
            && !in_build_closure
            && kind != UnitKind::ProcMacro
        {
            CompileMode::Check
        } else {
            CompileMode::Build
        };
        let artifact_key = artifact
            .as_ref()
            .map(|(spec, alias, _)| (spec.clone(), alias.clone()));
        let key = (
            package.clone(),
            kind,
            host,
            target_name.to_owned(),
            mode,
            artifact_key,
        );
        if let Some(id) = self.memo.get(&key) {
            return Ok(*id);
        }
        if !self.visiting.insert(key.clone()) {
            bail!("cycle in the unit graph: {package} ({kind:?}, {target_name})");
        }

        let (dir, targets) = self.source(package)?;
        let definition = targets
            .iter()
            .find(|target| target.name == target_name && kind_matches(target, kind))
            .ok_or_else(|| anyhow!("{} has no target `{}` for {:?}", package, target_name, kind))?
            .clone();

        let node = self
            .resolve
            .nodes
            .get(package)
            .ok_or_else(|| anyhow!("unresolved package: {package}"))?;

        let build_script = if kind == UnitKind::BuildScript {
            None
        } else {
            let script = targets.iter().find(|t| t.kind == TargetKind::BuildScript);
            match script {
                Some(script) => Some(self.ensure_unit(
                    package,
                    UnitKind::BuildScript,
                    true,
                    &script.name,
                    true,
                    None,
                )?),
                None => None,
            }
        };

        // Resolver v2/v3: features of this unit's namespace instead of the
        // resolver's union (v1 leaves `features` empty and keeps the union).
        let unit_features = self
            .features
            .as_ref()
            .and_then(|features| features.features(package, host))
            .cloned()
            .unwrap_or_else(|| node.features.clone());

        let is_root = package == &self.resolve.root;
        let mut deps = BTreeMap::new();
        let mut unit_metadata_deps_pending: Vec<UnitId> = Vec::new();
        for (alias, edge) in &node.dependencies {
            // An optional dependency only exists for namespaces where a
            // feature activated it. If the feature pass produced nothing for
            // this namespace, keep the resolver's union.
            if edge.optional
                && let Some(features) = self.features.as_ref()
                && features.features(package, host).is_some()
                && !features.is_dep_activated(package, host, alias)
            {
                continue;
            }
            // The resolve covers every platform; only build this one's deps.
            if let Some(platform) = self.feature_request.map(|request| &request.platform)
                && let Some(target) = &edge.target
                && !crate::platform::eval_cfg(target, platform)
            {
                continue;
            }
            if kind == UnitKind::BuildScript && edge.kind != "build" {
                continue;
            }
            if kind != UnitKind::BuildScript && edge.kind == "build" {
                continue;
            }
            let wants_dev =
                is_root && matches!(kind, UnitKind::Test | UnitKind::Bench | UnitKind::Example);
            if edge.kind == "dev" && !wants_dev {
                continue;
            }
            let (_, dep_targets) = self.source(&edge.package)?;
            let macro_target = dep_targets
                .iter()
                .find(|t| t.kind == TargetKind::Lib && t.proc_macro);
            let (dep_kind, dep_name) = match macro_target {
                Some(target) => (UnitKind::ProcMacro, target.name.clone()),
                None => {
                    let lib = dep_targets
                        .iter()
                        .find(|t| t.kind == TargetKind::Lib && !t.proc_macro)
                        .ok_or_else(|| anyhow!("{} has no library", edge.package))?;
                    (UnitKind::Lib, lib.name.clone())
                }
            };
            let dep_host = host || edge.host || dep_kind == UnitKind::ProcMacro;
            let closure = in_build_closure
                || kind == UnitKind::BuildScript
                || dep_kind == UnitKind::ProcMacro;

            if !edge.artifact.is_empty() {
                // An artifact dependency builds specific targets of the crate
                // for a build script / rustc to consume via CARGO_* env vars,
                // not as a `--extern` library.
                let mut artifact_ids = Vec::new();
                for spec in &edge.artifact {
                    let (kind, target_name, crate_type) = match spec.as_str() {
                        "cdylib" => (UnitKind::Lib, dep_name.clone(), Some("cdylib")),
                        "staticlib" => (UnitKind::Lib, dep_name.clone(), Some("staticlib")),
                        "bin" => {
                            for bin in dep_targets.iter().filter(|t| t.kind == TargetKind::Bin) {
                                artifact_ids.push(self.ensure_unit(
                                    &edge.package,
                                    UnitKind::Bin,
                                    dep_host,
                                    &bin.name,
                                    closure,
                                    Some((spec.clone(), alias.clone(), "bin".into())),
                                )?);
                            }
                            continue;
                        }
                        other if let Some(name) = other.strip_prefix("bin:") => {
                            (UnitKind::Bin, name.to_owned(), Some("bin"))
                        }
                        other => bail!("'{other}' is not a valid artifact specifier"),
                    };
                    artifact_ids.push(self.ensure_unit(
                        &edge.package,
                        kind,
                        dep_host,
                        &target_name,
                        closure,
                        Some((spec.clone(), alias.clone(), crate_type.unwrap().into())),
                    )?);
                }
                if artifact_ids.is_empty() {
                    bail!(
                        "dependency `{alias}` in package `{}` requires a bin artifact to be present",
                        package.name
                    );
                }
                for artifact_id in artifact_ids {
                    if !unit_metadata_deps_pending.contains(&artifact_id) {
                        unit_metadata_deps_pending.push(artifact_id);
                    }
                }
                if edge.artifact_lib {
                    let dep_id = self.ensure_unit(
                        &edge.package,
                        dep_kind,
                        dep_host,
                        &dep_name,
                        closure,
                        None,
                    )?;
                    deps.insert(alias.clone(), dep_id);
                }
                continue;
            }
            let dep_id =
                self.ensure_unit(&edge.package, dep_kind, dep_host, &dep_name, closure, None)?;
            deps.insert(alias.clone(), dep_id);
        }

        if matches!(
            kind,
            UnitKind::Bin | UnitKind::Example | UnitKind::Test | UnitKind::Bench
        ) && let Some(lib) = targets
            .iter()
            .find(|target| target.kind == TargetKind::Lib && !target.proc_macro)
        {
            let lib_id = self.ensure_unit(
                package,
                UnitKind::Lib,
                host,
                &lib.name,
                in_build_closure,
                None,
            )?;
            deps.insert(lib.name.clone(), lib_id);
        }

        let metadata_deps: Vec<UnitId> = deps
            .values()
            .filter_map(|id| self.graph.units[*id].build_script)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if let Some(script) = build_script {
            let existing = &mut self.graph.units[script].metadata_deps;
            for id in &metadata_deps {
                if !existing.contains(id) {
                    existing.push(*id);
                }
            }
        }

        let mut unit_metadata_deps = metadata_deps.clone();
        unit_metadata_deps.extend(unit_metadata_deps_pending);
        if is_root && matches!(kind, UnitKind::Test | UnitKind::Bench) {
            let bins: Vec<String> = targets
                .iter()
                .filter(|target| target.kind == TargetKind::Bin)
                .map(|target| target.name.clone())
                .collect();
            for name in bins {
                let bin_id =
                    self.ensure_unit(package, UnitKind::Bin, host, &name, in_build_closure, None)?;
                if !unit_metadata_deps.contains(&bin_id) {
                    unit_metadata_deps.push(bin_id);
                }
            }
        }

        let manifest = dir.join("Cargo.toml");
        let parsed = parse_package(&manifest, &Table::new())?;
        let package_edition = parsed.edition.clone();
        let package_lints = parsed.lints.clone();
        let edition = definition.edition.clone().unwrap_or(package_edition);
        let crate_types = artifact
            .as_ref()
            .map(|(_, _, crate_type)| vec![crate_type.clone()])
            .unwrap_or_else(|| definition.crate_types.clone());
        let (artifact_spec, artifact_alias) = artifact
            .as_ref()
            .map(|(spec, alias, _)| (Some(spec.clone()), Some(alias.clone())))
            .unwrap_or((None, None));
        let id = self.graph.units.len();
        self.graph.units.push(Unit {
            id,
            package: package.clone(),
            kind,
            mode,
            host,
            profile: self.profile.clone(),
            features: unit_features.clone(),
            edition,
            src_dir: dir.clone(),
            src_path: dir.join(&definition.path),
            crate_name: definition.name.replace('-', "_"),
            target_name: definition.name.clone(),
            filename: definition.filename.clone(),
            crate_types,
            harness: definition.harness,
            artifact: artifact_spec,
            artifact_alias,
            lints: package_lints.clone(),
            deps,
            metadata_deps: unit_metadata_deps,
            build_script,
            external: matches!(
                &package.source,
                crate::resolver::SourceId::Registry { .. } | crate::resolver::SourceId::Git { .. }
            ),
        });
        self.memo.insert(key.clone(), id);
        self.visiting.remove(&key);
        Ok(id)
    }
}

fn default_true() -> bool {
    true
}

/// Whether the target was named on the command line (`--bin x`, ...).
fn explicitly_requested(kind: UnitKind, name: &str, filter: &TargetNameFilter) -> bool {
    match kind {
        UnitKind::Bin => filter.bins.iter().any(|requested| requested == name),
        UnitKind::Example => filter.examples.iter().any(|requested| requested == name),
        UnitKind::Test => filter.tests.iter().any(|requested| requested == name),
        UnitKind::Bench => filter.benches.iter().any(|requested| requested == name),
        _ => false,
    }
}

fn kind_matches(target: &TargetDef, kind: UnitKind) -> bool {
    match kind {
        UnitKind::Lib => target.kind == TargetKind::Lib && !target.proc_macro,
        UnitKind::ProcMacro => target.kind == TargetKind::Lib && target.proc_macro,
        UnitKind::Bin => target.kind == TargetKind::Bin,
        UnitKind::BuildScript => target.kind == TargetKind::BuildScript,
        UnitKind::Example => target.kind == TargetKind::Example,
        UnitKind::Test => target.kind == TargetKind::Test,
        UnitKind::Bench => target.kind == TargetKind::Bench,
    }
}
