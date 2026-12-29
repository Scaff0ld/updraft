//! Dependency resolution.

mod convert;
pub(crate) use convert::dependency_to_index;
mod feature_resolver;
pub use feature_resolver::{FeatureOptions, FeatureRequest, resolve_features};
mod features;
mod pubgrub_solver;
mod solver;
mod types;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use toml_edit::{Item, TableLike};

use crate::{
    index::{IndexProvider, LockedIndex},
    lockfile::Lockfile,
    manifest::Workspace,
};

pub use types::{
    DEFAULT_INDEX, FeaturesFor, GitSourceProvider, PackageId, Resolve, ResolveOptions,
    ResolvedEdge, ResolvedFeatures, ResolvedNode, SourceId,
};

use solver::Solver;

pub fn resolve(
    workspace: &Workspace,
    index: &dyn IndexProvider,
    lock: Option<&Lockfile>,
    options: &ResolveOptions,
) -> Result<Resolve> {
    // Locked versions act as preferences and as an offline fallback, like
    // Cargo's `register_previous_locks`.
    let locked_index = LockedIndex::new(index, lock);
    let index: &dyn IndexProvider = &locked_index;
    let mut options = ResolveOptions {
        platform: options.platform.clone(),
        include_dev: options.include_dev,
        git: options.git.clone(),
        assignments: BTreeMap::new(),
        forced_features: options.forced_features.clone(),
        all_features: options.all_features,
        no_default_features: options.no_default_features,
        incompatible_rust_versions: options.incompatible_rust_versions.clone(),
        pins: options.pins.clone(),
        patches: options.patches.clone(),
        feature_packages: options.feature_packages.clone(),
        include_inactive_targets: options.include_inactive_targets,
        index: options.index.clone(),
    };
    add_manifest_patches(workspace, &mut options)?;
    options.assignments = pubgrub_solver::solve_assignments(workspace, index, lock, &options)?;
    let mut solver = Solver::new(index, &options, lock);
    for package in &workspace.packages {
        solver.add_root(package)?;
    }
    solver.solve()?;
    solver.finish()
}

/// Merges `[patch]` and `[replace]` from the workspace root `Cargo.toml` into
/// the resolver's patch map. Configuration patches keep priority: they are
/// only overridden when the manifest defines the same package.
fn add_manifest_patches(workspace: &Workspace, options: &mut ResolveOptions) -> Result<()> {
    let manifest = workspace.root.join("Cargo.toml");
    let Ok(doc) = crate::manifest::read_doc(&manifest) else {
        return Ok(());
    };
    if let Some(patch) = doc.get("patch").and_then(Item::as_table) {
        for entries in patch.iter().filter_map(|(_, item)| item.as_table_like()) {
            apply_patch_entries(entries, &workspace.root, options)?;
        }
    }
    if let Some(replace) = doc.get("replace").and_then(Item::as_table) {
        // `[replace]` keys are `name:version`; the version is not enforced yet.
        for (spec, item) in replace.iter() {
            let name = spec.split(':').next().unwrap_or(spec);
            if let Some(package) = patched_package(name, item, &workspace.root, options)? {
                options
                    .patches
                    .entry(package.name.clone())
                    .or_insert(package);
            }
        }
    }
    Ok(())
}

fn apply_patch_entries(
    entries: &dyn TableLike,
    workspace_root: &Path,
    options: &mut ResolveOptions,
) -> Result<()> {
    for (name, item) in entries.iter() {
        if let Some(package) = patched_package(name, item, workspace_root, options)? {
            options
                .patches
                .entry(package.name.clone())
                .or_insert(package);
        }
    }
    Ok(())
}

/// Loads the package a patch entry points at (local path or git checkout).
/// Registry-to-registry patches (`foo = "1.2"`) are not represented yet.
fn patched_package(
    key: &str,
    item: &Item,
    workspace_root: &Path,
    options: &ResolveOptions,
) -> Result<Option<crate::manifest::Package>> {
    let Some(table) = item.as_table_like() else {
        return Ok(None);
    };
    let directory: PathBuf = if let Some(path) = table.get("path").and_then(Item::as_str) {
        let path = Path::new(path);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace_root.join(path)
        }
    } else if let Some(url) = table.get("git").and_then(Item::as_str) {
        let rev = table
            .get("rev")
            .and_then(Item::as_str)
            .map(str::to_owned)
            .or_else(|| {
                table
                    .get("tag")
                    .and_then(Item::as_str)
                    .map(|tag| format!("tag:{tag}"))
            })
            .or_else(|| {
                table
                    .get("branch")
                    .and_then(Item::as_str)
                    .map(|branch| format!("branch:{branch}"))
            })
            .unwrap_or_default();
        let provider = options
            .git
            .as_ref()
            .ok_or_else(|| anyhow!("git patch `{url}` without a GitSourceProvider"))?;
        provider.manifest(url, &rev)?
    } else {
        return Ok(None);
    };

    let manifest = directory.join("Cargo.toml");
    if !manifest.is_file() {
        bail!(
            "patch `{key}` points to {} which has no Cargo.toml",
            directory.display()
        );
    }
    let inherited = crate::manifest::workspace_dependencies(&manifest);
    let package = crate::manifest::parse_package(&manifest, &inherited)
        .with_context(|| format!("loading patched package `{key}`"))?;
    Ok(Some(package))
}
