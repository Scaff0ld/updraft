use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Result, anyhow, bail};

use crate::report::{Reporter, State};
use crate::{
    config, fetch,
    index::{self},
    lockfile, manifest, plan, platform, resolver, store,
};

use super::*;

#[derive(Debug, Default, Clone)]
pub(crate) struct ResolveFlags {
    pub(crate) recursive: bool,
    pub(crate) workspace_only: bool,
    pub(crate) ignore_rust_version: bool,
}

/// `name`, `name@version` or `name:version` against a locked package.
pub(crate) fn lock_spec_matches(pkg: &lockfile::LockedPackage, spec: &str) -> bool {
    let (name, version) = match spec.split_once(['@', ':']) {
        Some((n, v)) => (n, Some(v)),
        None => (spec, None),
    };
    pkg.name == name && version.map(|v| v == pkg.version).unwrap_or(true)
}

pub(crate) struct ResolveOrUpdateArgs<'a> {
    pub(crate) path: Option<PathBuf>,
    pub(crate) is_update: bool,
    pub(crate) specs: &'a [String],
    pub(crate) precise: Option<&'a str>,
    pub(crate) dry_run: bool,
    pub(crate) offline: bool,
    pub(crate) flags: &'a ResolveFlags,
    pub(crate) reporter: &'a Reporter,
}

pub(crate) fn resolve_or_update(args: ResolveOrUpdateArgs<'_>) -> Result<()> {
    let ResolveOrUpdateArgs {
        path,
        is_update,
        specs,
        precise,
        dry_run,
        offline,
        flags,
        reporter,
    } = args;
    let start = path.unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    crate::sources::apply_config(&loaded, &workspace.root);
    let index = index::open(offline)?;
    let lock_path = loaded
        .resolver
        .lockfile_path
        .clone()
        .map(|p| {
            if p.is_absolute() {
                p
            } else {
                workspace.root.join(p)
            }
        })
        .unwrap_or_else(|| workspace.root.join(lockfile::FILE_NAME));

    if flags.workspace_only && (!specs.is_empty() || precise.is_some() || flags.recursive) {
        bail!("`--workspace` cannot be combined with package specs, `--precise` or `--recursive`");
    }
    if precise.is_some() && specs.len() != 1 {
        bail!("`--precise` requires exactly one package to update");
    }
    if precise.is_some() && flags.recursive {
        bail!("`--precise` cannot be combined with `--recursive`");
    }

    let mut previous =
        if is_update && specs.is_empty() && precise.is_none() && !flags.workspace_only {
            None
        } else {
            lockfile::Lockfile::load(&lock_path)?
        };

    let mut pins = BTreeMap::new();
    if is_update && !specs.is_empty() {
        if let Some(ref mut lock) = previous {
            let mut unlock: BTreeSet<String> = BTreeSet::new();
            for spec in specs {
                let matched: Vec<String> = lock
                    .packages
                    .iter()
                    .filter(|(_, pkg)| lock_spec_matches(pkg, spec))
                    .map(|(key, _)| key.clone())
                    .collect();
                if matched.is_empty() {
                    bail!("package ID specification `{spec}` did not match any packages");
                }
                unlock.extend(matched);
            }
            if flags.recursive {
                let mut stack: Vec<String> = unlock.iter().cloned().collect();
                while let Some(key) = stack.pop() {
                    if let Some(pkg) = lock.packages.get(&key) {
                        for dep in pkg.dependencies.values() {
                            if unlock.insert(dep.clone()) {
                                stack.push(dep.clone());
                            }
                        }
                    }
                }
            }
            lock.packages.retain(|key, _| !unlock.contains(key));
        }
        if let Some(version) = precise {
            let spec = &specs[0];
            let name = spec.split(['@', ':']).next().unwrap_or(spec).to_owned();
            let parsed = semver::Version::parse(version)
                .map_err(|e| anyhow!("`--precise {version}` is not a valid version: {e}"))?;
            pins.insert(name, parsed);
        }
    }

    reporter.begin_phase("resolve");
    reporter.status("resolve", State::Resolving, "resolving dependencies", 0, 0);
    let git = Arc::new(fetch::GitFetcher::new(
        store::Store::open()?,
        offline,
        reporter.clone(),
    ));
    let mut options = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
    options.incompatible_rust_versions = if flags.ignore_rust_version {
        Some("allow".into())
    } else {
        loaded
            .resolver
            .incompatible_rust_versions
            .clone()
            .or_else(|| {
                Some(
                    if workspace.resolver >= 3 {
                        "fallback"
                    } else {
                        "allow"
                    }
                    .to_owned(),
                )
            })
    };
    options.pins = pins;
    options.include_inactive_targets = true;
    options.patches = config_patches(&loaded, &workspace.root)?;
    options.index = loaded
        .registry
        .default
        .as_deref()
        .and_then(|name| loaded.registries.get(name))
        .and_then(|registry| registry.index.clone())
        .unwrap_or_else(|| resolver::DEFAULT_INDEX.into());
    let resolved = resolver::resolve(&workspace, &index, previous.as_ref(), &options)?;
    let lock = lockfile::Lockfile::from_resolve(&resolved);
    if !dry_run {
        lock.save(&lock_path)?;

        // Leave a resolution-only cache for the next `build`, which would
        // otherwise resolve the very same graph a second time.
        let rustc = format!(
            "{} {}",
            options.platform.triple, options.platform.rust_version
        );
        let incompatible: Option<&str> = if flags.ignore_rust_version {
            Some("allow")
        } else {
            loaded
                .resolver
                .incompatible_rust_versions
                .as_deref()
                .or(Some(if workspace.resolver >= 3 {
                    "fallback"
                } else {
                    "allow"
                }))
        };
        let extras = format!(
            "{}|resolver={}|alltargets",
            resolution_extras(
                &[],
                false,
                false,
                &[],
                false,
                &[],
                None,
                false,
                false,
                flags.ignore_rust_version,
                incompatible,
                &format!("{:?}", options.patches),
                &options.index,
            ),
            workspace.resolver
        );
        let key = plan::resolve_key(&workspace.root, &rustc, &extras)?;
        let out_root = loaded
            .build
            .target_dir
            .clone()
            .unwrap_or_else(|| workspace.root.join("target"))
            .join("updraft")
            .join("debug");
        if let Err(error) =
            plan::save_resolve(&plan::resolve_path_for(&out_root, &key), &key, &resolved)
        {
            reporter.info(&format!("warning: could not cache resolve: {error:#}"));
        }
    }
    reporter.end_phase();
    reporter.info(&format!(
        "{} {} packages -> {}",
        if dry_run { "would lock" } else { "resolved" },
        lock.packages.len(),
        display(&lock_path)
    ));
    reporter.finish("resolve");
    Ok(())
}
