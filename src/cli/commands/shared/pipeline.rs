use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, anyhow, bail};

use crate::cli::{CommonBuildArgs, cargo_bridge::GlobalFlags};
use crate::report::{Reporter, State};
use crate::{
    build, config, daemon, fetch, graph,
    index::{self},
    lockfile, manifest, plan, platform, resolver, store,
};

use super::*;

#[derive(Debug, Clone, Default)]
pub(crate) struct BuildSettings {
    pub(crate) release: bool,
    pub(crate) check: bool,
    pub(crate) offline: bool,
    pub(crate) features: Vec<String>,
    pub(crate) all_features: bool,
    pub(crate) no_default_features: bool,
    pub(crate) packages: Vec<String>,
    pub(crate) workspace: bool,
    pub(crate) exclude: Vec<String>,
    pub(crate) target: Option<String>,
    pub(crate) target_dir: Option<PathBuf>,
    pub(crate) locked: bool,
    pub(crate) frozen: bool,
    pub(crate) message_format: Vec<String>,
    pub(crate) jobs: Option<usize>,
    pub(crate) manifest_path: Option<PathBuf>,
    pub(crate) profile: Option<String>,
    pub(crate) unit_graph: bool,
    pub(crate) keep_going: bool,
    pub(crate) timings: bool,
    pub(crate) future_incompat_report: bool,
    pub(crate) ignore_rust_version: bool,
    pub(crate) default_profile: Option<&'static str>,
}

pub(crate) fn settings_from_common(
    common: &CommonBuildArgs,
    release: bool,
    check: bool,
    globals: GlobalFlags<'_>,
) -> BuildSettings {
    BuildSettings {
        release,
        check,
        offline: globals.offline,
        features: common.features.clone(),
        all_features: common.all_features,
        no_default_features: common.no_default_features,
        packages: common.package.clone(),
        workspace: common.workspace,
        exclude: common.exclude.clone(),
        target: common.target.clone(),
        target_dir: common.target_dir.clone(),
        locked: globals.locked,
        frozen: globals.frozen,
        message_format: common.message_format.clone(),
        jobs: common.jobs,
        manifest_path: common.manifest_path.clone(),
        profile: common.profile.clone(),
        unit_graph: common.unit_graph,
        keep_going: common.keep_going,
        timings: common.timings,
        future_incompat_report: common.future_incompat_report,
        ignore_rust_version: common.ignore_rust_version,
        default_profile: None,
    }
}

pub(crate) fn settings_from_profile_config(
    config: Option<&config::ProfileConfig>,
) -> build::ProfileSettings {
    let Some(config) = config else {
        return build::ProfileSettings::default();
    };
    build::ProfileSettings {
        opt_level: config.opt_level.clone(),
        debug: config.debug.clone(),
        debug_assertions: config.debug_assertions.clone(),
        overflow_checks: config.overflow_checks.clone(),
        lto: config.lto.clone(),
        codegen_units: config.codegen_units.clone(),
        panic: config.panic.clone(),
        strip: config.strip.clone(),
        rpath: config.rpath.clone(),
        split_debuginfo: config.split_debuginfo.clone(),
    }
}

pub(crate) fn config_patches(
    config: &config::Config,
    root: &Path,
) -> Result<BTreeMap<String, manifest::Package>> {
    let mut patches = BTreeMap::new();
    let mut paths: Vec<PathBuf> = config.paths.clone();
    for registry in config.patch.values() {
        for entry in registry.values() {
            if let Some(path) = &entry.path {
                paths.push(path.clone());
            }
        }
    }
    for path in paths {
        let absolute = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        let manifest = absolute.join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let package = manifest::parse_package(&manifest, &toml_edit::Table::new())?;
        patches.insert(package.name.clone(), package);
    }
    Ok(patches)
}

/// Shared resolve/fetch/build pipeline used by `build`, `check`, `test`,
/// `bench`, `run`, `doc`, `clippy`, `rustc`, `rustdoc`, and `install`.
pub(crate) fn build_project(
    path: Option<PathBuf>,
    settings: &BuildSettings,
    selection: graph::TargetSelection,
    name_filter: &graph::TargetNameFilter,
    reporter: &Reporter,
) -> Result<(String, build::BuildResult)> {
    let start = settings
        .manifest_path
        .clone()
        .unwrap_or_else(|| path.unwrap_or_else(|| PathBuf::from(".")));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load_for_workspace(&workspace.root).unwrap_or_default();
    let settings = {
        let mut effective = settings.clone();
        if effective.target_dir.is_none() {
            effective.target_dir = loaded.build.target_dir.clone();
        }
        if effective.jobs.is_none() {
            effective.jobs = loaded.build.jobs;
        }
        if !effective.offline {
            effective.offline = loaded.build.offline.or(loaded.net.offline).unwrap_or(false);
        }
        if !effective.release {
            effective.release = loaded.build.release.unwrap_or(false);
        }
        if env::var_os("RUSTFLAGS").is_none()
            && let Some(flags) = &loaded.build.rustflags
        {
            set_env("RUSTFLAGS", flags.join(" "));
        }
        if env::var_os("UPDRAFT_REMOTE_CACHE").is_none()
            && let Some(path) = &loaded.remote.cache
        {
            set_env("UPDRAFT_REMOTE_CACHE", path);
        }
        if env::var_os("UPDRAFT_INCREMENTAL").is_none()
            && let Some(value) = loaded.build.incremental
        {
            set_env("UPDRAFT_INCREMENTAL", if value { "1" } else { "0" });
        }
        effective
    };

    let mut compiler_flags: Vec<String> = Vec::new();
    let mut target_linker = None;
    let mut target_runner = None;
    let platform_name = settings.target.clone().unwrap_or_else(|| {
        platform::Platform::host()
            .map(|p| p.triple)
            .unwrap_or_default()
    });
    for (name, target) in &loaded.target {
        let matches = name == &platform_name
            || platform::eval_cfg(name, &platform::Platform::host().unwrap());
        if !matches {
            continue;
        }
        compiler_flags.extend(target.rustflags.iter().cloned());
        if target_linker.is_none() {
            target_linker = target.linker.clone();
        }
        if target_runner.is_none() {
            target_runner = target.runner.clone();
        }
    }
    if !compiler_flags.is_empty() && env::var_os("UPDRAFT_RUSTC_ARGS").is_none() {
        set_env("UPDRAFT_RUSTC_ARGS", compiler_flags.join(" "));
    }
    if let Some(runner) = target_runner
        && env::var_os("UPDRAFT_TARGET_RUNNER").is_none()
    {
        set_env("UPDRAFT_TARGET_RUNNER", runner);
    }

    let mut build_env = BTreeMap::new();
    for (name, value) in &loaded.env {
        if value.force() || env::var_os(name).is_none() {
            let resolved = match value {
                config::EnvValue::Detailed {
                    value,
                    relative: true,
                    ..
                } => {
                    let path = PathBuf::from(value);
                    let path = if path.is_absolute() {
                        path
                    } else {
                        workspace.root.join(path)
                    };
                    path.to_string_lossy().into_owned()
                }
                _ => value.value().to_owned(),
            };
            build_env.insert(name.clone(), resolved);
        }
    }

    crate::sources::apply_config(&loaded, &workspace.root);
    let source_config = loaded
        .source
        .get("crates-io")
        .and_then(|source| source.replace_with.as_deref())
        .and_then(|name| loaded.source.get(name));
    if env::var_os("UPDRAFT_SOURCE_LOCAL_REGISTRY").is_none()
        && let Some(path) = source_config.and_then(|source| source.local_registry.as_ref())
    {
        set_env("UPDRAFT_SOURCE_LOCAL_REGISTRY", path);
    }
    if env::var_os("UPDRAFT_SOURCE_GIT").is_none()
        && let Some(url) = source_config.and_then(|source| source.git.as_deref())
    {
        set_env("UPDRAFT_SOURCE_GIT", url);
        let rev = source_config
            .and_then(|source| {
                source
                    .rev
                    .clone()
                    .or_else(|| source.tag.clone().or_else(|| source.branch.clone()))
            })
            .unwrap_or_default();
        set_env("UPDRAFT_SOURCE_GIT_REV", rev);
    }
    if env::var_os("UPDRAFT_INDEX_URL").is_none()
        && let Some(name) = &loaded.registry.default
        && let Some(index) = loaded
            .registries
            .get(name)
            .and_then(|reg| reg.index.as_deref())
    {
        set_env("UPDRAFT_INDEX_URL", index);
    }

    let lock_path = loaded
        .resolver
        .lockfile_path
        .clone()
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                workspace.root.join(path)
            }
        })
        .unwrap_or_else(|| workspace.root.join(lockfile::FILE_NAME));
    let previous = lockfile::Lockfile::load(&lock_path)?;
    if (settings.locked || settings.frozen) && previous.is_none() {
        bail!("the lockfile does not exist and --locked/--frozen was passed");
    }
    let previous_text = fs::read_to_string(&lock_path).unwrap_or_default();
    let offline = settings.offline || settings.frozen;
    let index = index::open(offline)?;
    let store = store::Store::open()?;
    let release = settings.release
        || settings.profile.as_deref() == Some("release")
        || settings.profile.as_deref() == Some("bench");
    let profile_name = settings.profile.clone().unwrap_or_else(|| {
        settings
            .default_profile
            .unwrap_or(if release { "release" } else { "debug" })
            .to_owned()
    });
    let profile = profile_name.as_str();
    let dir_name = match profile {
        "test" => "debug",
        "bench" => "release",
        other => other,
    };
    let platform = match &settings.target {
        Some(triple) => platform::Platform::for_target(triple)?,
        None => platform::Platform::host()?,
    };
    let mode = if settings.check {
        graph::CompileMode::Check
    } else {
        graph::CompileMode::Build
    };
    let target_root = settings
        .target_dir
        .clone()
        .unwrap_or_else(|| workspace.root.join("target"));
    let out_root = target_root.join("updraft").join(dir_name);
    let rustc = format!("{} {}", platform.triple, platform.rust_version);

    let mut features: Vec<String> = settings
        .features
        .iter()
        .flat_map(|value| value.split([',', ' ']))
        .filter(|value| !value.is_empty())
        .map(|value| value.to_owned())
        .collect();
    features.sort();
    features.dedup();
    let incompatible: Option<&str> = if settings.ignore_rust_version {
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
    let patches = config_patches(&loaded, &workspace.root)?;
    let patches_text = format!("{patches:?}");
    let index_url = loaded
        .registry
        .default
        .as_deref()
        .and_then(|name| loaded.registries.get(name))
        .and_then(|registry| registry.index.clone())
        .unwrap_or_else(|| resolver::DEFAULT_INDEX.into());
    let resolution = format!(
        "{}|resolver={}|alltargets",
        resolution_extras(
            &features,
            settings.all_features,
            settings.no_default_features,
            &settings.packages,
            settings.workspace,
            &settings.exclude,
            settings.target.as_deref(),
            settings.locked,
            settings.frozen,
            settings.ignore_rust_version,
            incompatible,
            &patches_text,
            &index_url,
        ),
        workspace.resolver
    );
    let extras = format!("{resolution}|profile={profile}|filter={name_filter:?}");
    let resolve_key = plan::resolve_key(&workspace.root, &rustc, &resolution)?;
    let resolve_cache_path = plan::resolve_path_for(&out_root, &resolve_key);
    let signature = plan::signature(&workspace.root, profile, mode, &selection, &rustc, &extras)?;
    let plan_path = plan::path_for(&out_root, &signature);

    reporter.begin_phase("resolve");
    reporter.status("resolve", State::Resolving, "resolving dependencies", 0, 0);
    let (resolved, units) = match plan::load(&plan_path, &signature) {
        Some(cached) if !settings.unit_graph => {
            reporter.status("resolve", State::Cached, "loaded cached plan", 0, 0);
            reporter.end_phase();
            reporter.begin_phase("fetch");
            reporter.status("fetch", State::Cached, "dependencies already fetched", 0, 0);
            reporter.end_phase();
            (cached.resolve, cached.units)
        }
        _ => {
            let git = Arc::new(fetch::GitFetcher::new(
                store.clone(),
                offline,
                reporter.clone(),
            ));
            let daemon_result = if settings.ignore_rust_version {
                None
            } else {
                daemon::resolve_via_daemon(&workspace.root)
            };
            let resolved = match daemon_result {
                Some(cached) => cached,
                None => match plan::load_resolve(&resolve_cache_path, &resolve_key) {
                    Some(cached) => {
                        reporter.status("resolve", State::Cached, "loaded cached resolve", 0, 0);
                        cached
                    }
                    None => {
                        let mut options =
                            resolver::ResolveOptions::new(platform.clone()).with_git(git.clone());
                        options.forced_features = features.iter().cloned().collect();
                        options.feature_packages = if settings.workspace {
                            None
                        } else if !settings.packages.is_empty() {
                            Some(settings.packages.iter().cloned().collect())
                        } else {
                            workspace
                                .packages
                                .first()
                                .map(|package| BTreeSet::from([package.name.clone()]))
                        };
                        options.all_features = settings.all_features;
                        options.no_default_features = settings.no_default_features;
                        options.include_inactive_targets = true;
                        options.incompatible_rust_versions = incompatible.map(str::to_owned);
                        options.patches = patches.clone();
                        options.index = index_url.clone();
                        let resolved =
                            resolver::resolve(&workspace, &index, previous.as_ref(), &options)?;
                        if let Err(error) =
                            plan::save_resolve(&resolve_cache_path, &resolve_key, &resolved)
                        {
                            reporter.info(&format!("warning: could not cache resolve: {error:#}"));
                        }
                        resolved
                    }
                },
            };
            let next = lockfile::Lockfile::from_resolve(&resolved);
            let next_text = format!("{}\n", serde_json::to_string_pretty(&next)?);
            if settings.locked || settings.frozen {
                if next_text != previous_text {
                    bail!("the lockfile needs to be updated but --locked/--frozen was passed");
                }
            } else if previous.is_none() || next_text != previous_text {
                let _ = next.save(&lock_path);
            }
            reporter.end_phase();

            let mut roots: Vec<resolver::PackageId> = if !settings.packages.is_empty() {
                settings
                    .packages
                    .iter()
                    .map(|name| {
                        resolved
                            .nodes
                            .keys()
                            .find(|id| {
                                id.name == *name
                                    && matches!(
                                        id.source,
                                        resolver::SourceId::Workspace(_)
                                            | resolver::SourceId::Path(_)
                                    )
                            })
                            .cloned()
                            .ok_or_else(|| anyhow!("package `{name}` is not in the workspace"))
                    })
                    .collect::<Result<Vec<_>>>()?
            } else if settings.workspace {
                resolved
                    .nodes
                    .keys()
                    .filter(|id| matches!(id.source, resolver::SourceId::Workspace(_)))
                    .cloned()
                    .collect()
            } else {
                vec![resolved.root.clone()]
            };
            if !settings.exclude.is_empty() {
                roots.retain(|id| !settings.exclude.contains(&id.name));
            }

            let fetcher = fetch::Fetcher::new(store.clone(), offline, &resolved, reporter.clone());
            reporter.begin_phase("fetch");
            let feature_request = resolver::FeatureRequest {
                resolver: workspace.resolver,
                has_dev_units: selection.tests || selection.examples || selection.benches,
                forced_features: features.iter().cloned().collect(),
                all_features: settings.all_features,
                no_default_features: settings.no_default_features,
                platform: platform.clone(),
            };
            let units = graph::build_graph_filtered_with_features(
                &resolved,
                &fetcher,
                profile,
                mode,
                selection,
                name_filter,
                &roots,
                Some(&feature_request),
            )?;
            reporter.end_phase();
            // The lockfile may have been created/updated above and it is part
            // of the signature. Recompute it so the saved plan is keyed by the
            // state the next invocation will actually see; otherwise the
            // first plan is written under a signature no later build uses.
            let saved_signature =
                plan::signature(&workspace.root, profile, mode, &selection, &rustc, &extras)?;
            let saved_plan_path = plan::path_for(&out_root, &saved_signature);
            let cached_plan = plan::Plan {
                signature: saved_signature,
                resolve: resolved.clone(),
                units: units.clone(),
            };
            if let Err(error) = plan::save(&saved_plan_path, &cached_plan) {
                reporter.info(&format!("warning: could not cache build plan: {error:#}"));
            }
            (resolved, units)
        }
    };

    if settings.unit_graph {
        println!("{}", serde_json::to_string_pretty(&units)?);
        return Ok((
            profile.to_owned(),
            build::BuildResult {
                binaries: Vec::new(),
                binary_targets: Vec::new(),
                root_externs: std::collections::BTreeMap::new(),
                root_artifacts: std::collections::BTreeMap::new(),
                root_features: std::collections::BTreeMap::new(),
                units: units.units.len(),
                cache_hits: 0,
            },
        ));
    }

    let fetcher = fetch::Fetcher::new(store.clone(), offline, &resolved, reporter.clone());
    let mut needed = std::collections::BTreeSet::new();
    for unit in &units.units {
        needed.insert(unit.package.clone());
    }
    for package in &needed {
        fetcher.ensure_source(package)?;
    }
    if !settings.message_format.is_empty() {
        set_env("UPDRAFT_MESSAGE_FORMAT", settings.message_format.join(","));
    }

    let mut profile_settings = build::ProfileSettings::default();
    let profile_key = if profile == "debug" { "dev" } else { profile };
    let mut current_profile = profile_key.to_owned();
    let mut visited = std::collections::BTreeSet::new();
    while visited.insert(current_profile.clone()) {
        let Some(entry) = loaded.profile.get(&current_profile) else {
            break;
        };
        if profile_settings.opt_level.is_none() {
            profile_settings.opt_level = entry.opt_level.clone();
        }
        if profile_settings.debug.is_none() {
            profile_settings.debug = entry.debug.clone();
        }
        if profile_settings.debug_assertions.is_none() {
            profile_settings.debug_assertions = entry.debug_assertions.clone();
        }
        if profile_settings.overflow_checks.is_none() {
            profile_settings.overflow_checks = entry.overflow_checks.clone();
        }
        if profile_settings.lto.is_none() {
            profile_settings.lto = entry.lto.clone();
        }
        if profile_settings.codegen_units.is_none() {
            profile_settings.codegen_units = entry.codegen_units.clone();
        }
        if profile_settings.panic.is_none() {
            profile_settings.panic = entry.panic.clone();
        }
        if profile_settings.strip.is_none() {
            profile_settings.strip = entry.strip.clone();
        }
        if profile_settings.rpath.is_none() {
            profile_settings.rpath = entry.rpath.clone();
        }
        if profile_settings.split_debuginfo.is_none() {
            profile_settings.split_debuginfo = entry.split_debuginfo.clone();
        }
        if let Some(parent) = &entry.inherits {
            current_profile = parent.clone();
            continue;
        }
        break;
    }
    let profile_entry = loaded.profile.get(profile_key);
    let build_override = profile_entry
        .and_then(|entry| entry.build_override.as_deref())
        .map(|entry| settings_from_profile_config(Some(entry)));
    let package_profiles = profile_entry
        .map(|entry| {
            entry
                .package
                .iter()
                .map(|(name, config)| (name.clone(), settings_from_profile_config(Some(config))))
                .collect()
        })
        .unwrap_or_default();

    if env::var_os("UPDRAFT_INCREMENTAL").is_none()
        && let Some(value) = loaded
            .profile
            .get(profile_key)
            .and_then(|entry| entry.incremental.as_deref())
    {
        set_env(
            "UPDRAFT_INCREMENTAL",
            if value == "true" || value == "1" {
                "1"
            } else {
                "0"
            },
        );
    }

    let result = build::build(
        &units,
        &store,
        &out_root,
        &build::BuildOptions {
            release,
            mode,
            platform,
            target: settings.target.clone(),
            jobs: settings.jobs,
            env: build_env,
            linker: target_linker,
            profile: profile_settings,
            profile_name: profile.to_owned(),
            build_override,
            package_profiles,
            keep_going: settings.keep_going,
            timings: settings.timings,
            future_incompat: settings.future_incompat_report,
        },
        reporter,
    )?;

    Ok((profile.to_owned(), result))
}

pub(crate) fn select_workspace_packages<'a>(
    ws: &'a manifest::Workspace,
    packages: &[String],
    all: bool,
    exclude: &[String],
) -> Result<Vec<&'a manifest::Package>> {
    let mut selected: Vec<&manifest::Package> = if !packages.is_empty() {
        packages
            .iter()
            .map(|name| {
                ws.packages
                    .iter()
                    .find(|p| p.name == *name)
                    .ok_or_else(|| anyhow!("package `{name}` is not in the workspace"))
            })
            .collect::<Result<Vec<_>>>()?
    } else if all {
        ws.packages.iter().collect()
    } else {
        ws.packages.first().into_iter().collect()
    };
    if !exclude.is_empty() {
        selected.retain(|p| !exclude.contains(&p.name));
    }
    Ok(selected)
}
