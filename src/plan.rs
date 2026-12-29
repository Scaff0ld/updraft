//! Cached build plan: resolution + unit graph memoized between invocations.
//!
//! A warm `updraft build` should not have to talk to the sparse index, parse
//! every `Cargo.toml` of every dependency, or re-run both solver passes. The
//! signature covers everything that can change the resolve or the graph:
//! manifests (workspace and path deps), `Updraft.lock`, RUSTFLAGS, rustc
//! identity, profile, compile mode and target selection.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    cache_version,
    fingerprint::FingerprintBuilder,
    graph::{CompileMode, TargetSelection, UnitGraph},
    lockfile,
    resolver::Resolve,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub signature: String,
    pub resolve: Resolve,
    pub units: UnitGraph,
}

/// A cached `Resolve` without the unit graph. Its key covers only the inputs
/// that affect resolution, so different profiles/target selections can share
/// the same resolved graph. `updraft resolve` writes it and the next `build`
/// reads it instead of resolving again.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedResolve {
    key: String,
    resolve: Resolve,
}

pub fn signature(
    root: &Path,
    profile: &str,
    mode: CompileMode,
    selection: &TargetSelection,
    rustc: &str,
    extras: &str,
) -> Result<String> {
    let mut manifests: BTreeSet<PathBuf> = BTreeSet::new();
    collect_manifests(root, &mut manifests)?;

    // Path dependencies can live outside the workspace root.
    if let Some(lock) = lockfile::Lockfile::load(&root.join(lockfile::FILE_NAME))? {
        for package in lock.packages.values() {
            if let Some(path) = package.source.strip_prefix("path+") {
                manifests.insert(PathBuf::from(path).join("Cargo.toml"));
            }
        }
    }

    let mut builder = FingerprintBuilder::new();
    builder.str(cache_version::PLAN);
    builder.str(extras);
    builder.str(&root.to_string_lossy().replace('\\', "/"));
    builder.str(profile);
    builder.str(&format!("{mode:?}"));
    builder.str(&format!("{selection:?}"));
    builder.str(rustc);
    builder.str(&std::env::var("RUSTFLAGS").unwrap_or_default());
    builder.str(env!("CARGO_PKG_VERSION"));
    for path in manifests {
        builder.path(&path, root);
        builder.bytes(&fs::read(&path).with_context(|| format!("reading {}", path.display()))?);
    }
    if let Ok(bytes) = fs::read(root.join(lockfile::FILE_NAME)) {
        builder.bytes(&bytes);
    }
    Ok(builder.finish().hex)
}

fn collect_manifests(dir: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "target" || name == ".git" || name.starts_with('.') {
                continue;
            }
            collect_manifests(&path, out)?;
        } else if entry.file_name().to_str() == Some("Cargo.toml") {
            out.insert(path);
        }
    }
    Ok(())
}

/// File name derived from the full signature: `build`, `test`,
/// `--all-targets`, `--release`, etc. can coexist without evicting each other.
pub fn path_for(dir: &Path, signature: &str) -> PathBuf {
    dir.join(format!(
        "plan-{}.json",
        &signature[..16.min(signature.len())]
    ))
}

/// Key for the resolution-only cache. Profile, mode and target selection are
/// pinned to fixed values so only resolution inputs remain in the hash.
pub fn resolve_key(root: &Path, rustc: &str, extras: &str) -> Result<String> {
    signature(
        root,
        "debug",
        CompileMode::Build,
        &TargetSelection::default(),
        rustc,
        extras,
    )
}

pub fn resolve_path_for(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("resolve-{}.json", &key[..16.min(key.len())]))
}

pub fn load_resolve(path: &Path, key: &str) -> Option<Resolve> {
    let text = fs::read_to_string(path).ok()?;
    let cached: CachedResolve = serde_json::from_str(&text).ok()?;
    (cached.key == key).then_some(cached.resolve)
}

pub fn save_resolve(path: &Path, key: &str, resolve: &Resolve) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let cached = CachedResolve {
        key: key.to_owned(),
        resolve: resolve.clone(),
    };
    let bytes = serde_json::to_vec(&cached)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &bytes)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) if path.exists() => {
            let _ = fs::remove_file(&tmp);
            Ok(())
        }
        Err(error) => Err(error).with_context(|| format!("writing {}", path.display())),
    }
}

/// Returns `None` when the file is missing, corrupt or belongs to another
/// manifest/toolchain/profile combination.
pub fn load(path: &Path, signature: &str) -> Option<Plan> {
    let text = fs::read_to_string(path).ok()?;
    let plan: Plan = serde_json::from_str(&text).ok()?;
    (plan.signature == signature).then_some(plan)
}

pub fn save(path: &Path, plan: &Plan) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(plan)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &bytes).with_context(|| format!("writing {}", tmp.display()))?;
    match fs::rename(&tmp, path) {
        Ok(()) => {}
        Err(_) if path.exists() => {
            let _ = fs::remove_file(&tmp);
        }
        Err(error) => return Err(error.into()),
    }

    // Bound the number of cached variants (build, test, --all-targets, old
    // signatures) without evicting a plan that another command still uses.
    const MAX_PLANS: usize = 8;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let mut plans: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            let is_plan =
                text == "plan.json" || (text.starts_with("plan-") && text.ends_with(".json"));
            if !is_plan {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            plans.push((modified, entry.path()));
        }
    }
    plans.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, old) in plans.into_iter().skip(MAX_PLANS) {
        let _ = fs::remove_file(old);
    }
    Ok(())
}
