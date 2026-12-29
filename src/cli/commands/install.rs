use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, anyhow, bail};

use crate::cli::{Cmd, compat};
use crate::report::Reporter;
use crate::{
    config, fetch, graph,
    index::{self, IndexProvider},
    lockfile, manifest, platform, resolver, store,
};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Install {
        crates,
        version,
        index: _,
        registry: _,
        git,
        branch,
        tag,
        rev,
        path,
        force,
        root,
        list,
        no_track,
        dry_run,
        debug,
        bin,
        bins,
        example,
        examples,
        common,
    } = command
    else {
        unreachable!("`Install` is dispatched by its own variant")
    };

    let store = store::Store::open()?;
    let default_bin = store.root().join("../../bin");
    let bin_dir = root
        .map(|r| r.join("bin"))
        .or_else(|| {
            config::load(Path::new("."))
                .ok()
                .and_then(|config| config.install.root.map(|r| r.join("bin")))
        })
        .unwrap_or(default_bin);

    if list {
        compat::list_installed(&bin_dir)?;
        return Ok(());
    }

    let install_specs: Vec<(String, Option<String>)> = if crates.is_empty() {
        if path.is_some() || git.is_some() {
            vec![(String::new(), version.clone())]
        } else {
            bail!("specify a crate name, `--path`, or `--git`");
        }
    } else {
        crates
            .iter()
            .map(|c| compat::parse_crate_spec(c, version.as_deref()))
            .collect::<Result<Vec<_>>>()?
    };

    let selection = if !bin.is_empty() || !example.is_empty() || bins || examples {
        graph::TargetSelection {
            lib: true,
            bins,
            examples,
            tests: false,
            benches: false,
        }
    } else {
        graph::TargetSelection {
            lib: true,
            bins: true,
            examples: false,
            tests: false,
            benches: false,
        }
    };
    let name_filter = graph::TargetNameFilter {
        bins: bin,
        examples: example,
        ..Default::default()
    };
    let settings = settings_from_common(&common, !debug, false, globals);

    for (crate_name, ver_req_str) in install_specs {
        let (source, label) = if let Some(p) = &path {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                env::current_dir()?.join(p)
            };
            let ws = manifest::load_workspace(&abs)?;
            let pkg = if crate_name.is_empty() {
                ws.packages
                    .first()
                    .ok_or_else(|| anyhow!("no package at path"))?
            } else {
                ws.packages
                    .iter()
                    .find(|pkg| pkg.name == crate_name)
                    .ok_or_else(|| anyhow!("package `{crate_name}` not found"))?
            };
            let key = format!("{} {} (path+{})", pkg.name, pkg.version, display(&abs));
            (abs, key)
        } else if let Some(url) = &git {
            let rev_spec = rev
                .as_deref()
                .map(str::to_owned)
                .or_else(|| tag.as_deref().map(|t| format!("tag:{t}")))
                .or_else(|| branch.as_deref().map(|b| format!("branch:{b}")))
                .unwrap_or_default();
            let co = fetch::GitFetcher::new(store.clone(), false, reporter.clone())
                .checkout(url, &rev_spec)?;
            let ws = manifest::load_workspace(&co)?;
            let pkg = if crate_name.is_empty() {
                ws.packages
                    .first()
                    .ok_or_else(|| anyhow!("no package in git repo"))?
            } else {
                ws.packages
                    .iter()
                    .find(|pkg| pkg.name == crate_name)
                    .ok_or_else(|| anyhow!("package `{crate_name}` not found"))?
            };
            let key = format!("{} {} (git+{url})", pkg.name, pkg.version);
            (co, key)
        } else {
            let index = index::open(globals.offline || globals.frozen)?;
            let entries = index.versions(&crate_name)?;
            let requirement = ver_req_str
                .as_deref()
                .map(semver::VersionReq::parse)
                .transpose()?;
            let selected = entries
                .iter()
                .filter(|e| !e.yanked)
                .filter_map(|entry| entry.version().ok())
                .filter(|candidate| {
                    requirement
                        .as_ref()
                        .map(|req| req.matches(candidate))
                        .unwrap_or(true)
                })
                .max()
                .ok_or_else(|| anyhow!("no matching version of `{crate_name}`"))?;
            let package = resolver::PackageId {
                name: crate_name.clone(),
                version: selected.clone(),
                source: resolver::SourceId::Registry {
                    index: resolver::DEFAULT_INDEX.into(),
                },
            };
            let empty = resolver::Resolve {
                root: package.clone(),
                nodes: BTreeMap::new(),
            };
            fetch::Fetcher::new(store.clone(), false, &empty, reporter.clone())
                .ensure_source(&package)?;
            let src_dir = store.src_dir(&crate_name, &selected.to_string());
            let key = format!(
                "{crate_name} {selected} (registry+https://github.com/rust-lang/crates.io-index)"
            );
            (src_dir, key)
        };

        if dry_run {
            reporter.info(&format!("dry run: would install {label}"));
            continue;
        }
        let installed = install_from_source(
            &source,
            &bin_dir,
            force,
            &settings,
            selection,
            &name_filter,
            reporter,
        )?;
        if installed.is_empty() {
            bail!("no binaries were installed for `{label}`");
        }
        if !no_track {
            compat::record_installed(&bin_dir, &label, &installed)?;
        }
        for binary in installed {
            reporter.info(&format!("installed {}", display(&binary)));
        }
    }

    Ok(())
}

pub(crate) fn install_from_source(
    source: &Path,
    bin_dir: &Path,
    force: bool,
    settings: &BuildSettings,
    selection: graph::TargetSelection,
    name_filter: &graph::TargetNameFilter,
    reporter: &Reporter,
) -> Result<Vec<PathBuf>> {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary =
        env::temp_dir().join(format!("updraft-install-{}-{unique}", std::process::id()));
    fs::create_dir_all(&temporary)?;
    copy_dir_skip_target(source, &temporary)?;

    let workspace = manifest::load_workspace(&temporary)?;
    let index = index::open(settings.offline || settings.frozen)?;
    let store = store::Store::open()?;
    let git = Arc::new(fetch::GitFetcher::new(
        store.clone(),
        settings.offline || settings.frozen,
        reporter.clone(),
    ));
    let options = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
    let resolved = resolver::resolve(&workspace, &index, None, &options)?;
    lockfile::Lockfile::from_resolve(&resolved).save(&workspace.root.join(lockfile::FILE_NAME))?;

    let (_, result) = build_project(
        Some(temporary.clone()),
        settings,
        selection,
        name_filter,
        reporter,
    )?;
    fs::create_dir_all(bin_dir)?;
    let mut installed = Vec::new();
    for binary in result.binaries {
        let destination = bin_dir.join(
            binary
                .file_name()
                .ok_or_else(|| anyhow!("bad binary name"))?,
        );
        if destination.exists() && !force {
            continue;
        }
        fs::copy(&binary, &destination)?;
        installed.push(destination);
    }
    let _ = fs::remove_dir_all(&temporary);
    Ok(installed)
}

pub(crate) fn copy_dir_skip_target(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "target" || name_str == ".git" {
            continue;
        }
        let destination = to.join(&name);
        if entry.path().is_dir() {
            copy_dir_skip_target(&entry.path(), &destination)?;
        } else {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}
