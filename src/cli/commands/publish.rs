//! `updraft publish`: packages the selected workspace members, uploads them
//! to the registry in dependency order and waits for them to show up.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use semver::Version;
use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item};

use crate::cli::{Cmd, CommonBuildArgs};
use crate::index::{self, IndexProvider};
use crate::registry as registry_mod;
use crate::{config, manifest};

use super::Cx;
use super::package::{
    PackageRequest, PackagedCrate, dependency_names, order_by_dependencies, package_workspace,
    reset_overlay, target_root_for, visit_dependency_tables,
};
use super::shared::*;

const CRATES_IO_REGISTRY_URL: &str = "https://github.com/rust-lang/crates.io-index";
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

/// What the manifest says about where a package may be published.
enum PublishPolicy {
    Any,
    Never,
    Only(Vec<String>),
}

struct Candidate {
    name: String,
    version: String,
    doc: DocumentMut,
    policy: PublishPolicy,
}

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let Cmd::Publish {
        path,
        dry_run,
        allow_dirty,
        no_verify,
        registry,
        index,
        token,
        common,
    } = command
    else {
        unreachable!("`Publish` is dispatched by its own variant")
    };

    let start = common
        .manifest_path
        .clone()
        .or(path)
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let selected = select_workspace_packages(
        &workspace,
        &common.package,
        common.workspace,
        &common.exclude,
    )?;

    let mut candidates = Vec::new();
    for package in &selected {
        let manifest_path = package.manifest_dir.join("Cargo.toml");
        let text = manifest::normalize::normalize(&manifest_path, false)?.text;
        let doc: DocumentMut = text.parse()?;
        let policy = match doc.get("package").and_then(|p| p.get("publish")) {
            Some(Item::Value(value)) => match value {
                toml_edit::Value::Boolean(flag) if !*flag.value() => PublishPolicy::Never,
                toml_edit::Value::Array(list) => {
                    let registries: Vec<String> = list
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect();
                    if registries.is_empty() {
                        PublishPolicy::Never
                    } else {
                        PublishPolicy::Only(registries)
                    }
                }
                _ => PublishPolicy::Any,
            },
            _ => PublishPolicy::Any,
        };
        candidates.push(Candidate {
            name: package.name.clone(),
            version: package.version.clone(),
            doc,
            policy,
        });
    }

    // `package.publish = false` is an error when asked for explicitly, and
    // silently skipped when the whole workspace was selected.
    let allow_unpublishable = common.package.is_empty();
    let (unpublishable, publishable): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|c| matches!(c.policy, PublishPolicy::Never));
    if !unpublishable.is_empty() && !allow_unpublishable {
        bail!(
            "{} cannot be published.\n`package.publish` must be set to `true` or a non-empty list in Cargo.toml to publish.",
            unpublishable
                .iter()
                .map(|c| format!("`{}`", c.name))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if publishable.is_empty() {
        let n = unpublishable.len();
        eprintln!(
            "warning: nothing to publish, but found {n} unpublishable package{}\n  |\n  = help: to publish packages, set `package.publish` to `true` or a non-empty list",
            if n == 1 { "" } else { "s" }
        );
        return Ok(());
    }

    // Registry allow-list (`package.publish = ["registry"]`).
    let registry_label = registry.clone().unwrap_or_else(|| "crates-io".to_owned());
    if index.is_some() {
        if publishable
            .iter()
            .any(|c| matches!(c.policy, PublishPolicy::Only(_)))
        {
            eprintln!(
                "warning: `--index` will ignore registries set by `package.publish` in Cargo.toml, and may cause unexpected push to prohibited registry\nhelp: use `--registry` instead or set `publish = true` in Cargo.toml to suppress this warning"
            );
        }
    } else {
        for candidate in &publishable {
            if let PublishPolicy::Only(allowed) = &candidate.policy
                && !allowed.contains(&registry_label)
            {
                bail!(
                    "`{}` cannot be published.\nThe registry `{}` is not listed in the `package.publish` value in Cargo.toml.",
                    candidate.name,
                    registry_label
                );
            }
        }
    }

    let (reg_name, api, found_token) = registry_mod::publish_target(
        registry.as_deref(),
        index.as_deref(),
        token.as_deref(),
        &workspace.root,
    )?;
    if !dry_run && found_token.is_none() {
        bail!(
            "no token found for registry `{reg_name}`, please run `updraft login`\nor use the `--token` flag or the UPDRAFT_REGISTRY_TOKEN environment variable"
        );
    }
    let describe = registry_mod::describe(&reg_name);
    let loaded = config::load(&workspace.root).unwrap_or_default();

    // Publish dependencies before their dependents.
    let order = publish_order(&publishable)?;
    let names: Vec<String> = publishable.iter().map(|c| c.name.clone()).collect();
    let mut published: Vec<String> = Vec::new();
    let offline = cx.globals.offline || cx.globals.frozen;

    // Crates cannot be uploaded to crates.io with dependencies from other registries.
    if reg_name == "crates-io" && index.is_none() {
        for candidate in &publishable {
            check_registry_dependencies(candidate, &loaded)?;
        }
    }
    // Refuse early if any version is already published.
    if !offline {
        for candidate in &publishable {
            let exists = registry_mod::crate_has_version(
                &candidate.name,
                &candidate.version,
                registry.as_deref(),
                index.as_deref(),
                &workspace.root,
            )
            .unwrap_or(false);
            if exists {
                if dry_run {
                    eprintln!(
                        "warning: crate {}@{} already exists on {describe}",
                        candidate.name, candidate.version
                    );
                } else {
                    bail!(
                        "crate {}@{} already exists on {describe}",
                        candidate.name,
                        candidate.version
                    );
                }
            }
        }
    }

    let target_root = target_root_for(&workspace.root, &common, &loaded);
    reset_overlay(&target_root);
    let request = PackageRequest {
        start: Some(start.clone()),
        allow_dirty,
        list: false,
        verify: !no_verify,
        check_metadata: true,
        include_lockfile: true,
        registry: registry.clone(),
        index: index.clone(),
    };

    if dry_run {
        // Everything is packaged in one go: dependents are verified against
        // their freshly packaged dependencies (served by the overlay).
        let mut all: CommonBuildArgs = common.clone();
        all.package = names.clone();
        all.workspace = false;
        all.exclude.clear();
        for packaged in package_workspace(cx, &all, &request)? {
            if !cx.globals.quiet {
                cx.reporter.info(&format!(
                    "Uploading {} v{} ({})",
                    packaged.name,
                    packaged.version,
                    display(&packaged.manifest_dir)
                ));
            }
            eprintln!("warning: aborting upload due to dry run");
        }
        return Ok(());
    }

    for index_in_list in order {
        let candidate = &publishable[index_in_list];

        let mut single: CommonBuildArgs = common.clone();
        single.package = vec![candidate.name.clone()];
        single.workspace = false;
        single.exclude.clear();
        let packaged = package_workspace(cx, &single, &request)?
            .into_iter()
            .next()
            .with_context(|| format!("`{}` produced no package", candidate.name))?;

        if !cx.globals.quiet {
            cx.reporter.info(&format!(
                "Uploading {} v{} ({})",
                candidate.name,
                candidate.version,
                display(&packaged.manifest_dir)
            ));
        }

        let new_crate = prepare_transmit(&packaged, &reg_name, &loaded)?;
        let tarball = fs::read(&packaged.crate_path)
            .with_context(|| format!("failed to read `{}`", display(&packaged.crate_path)))?;
        let warnings = registry_mod::publish_crate(
            &api,
            found_token.as_deref().expect("checked above"),
            &new_crate.to_string(),
            &tarball,
        )
        .with_context(|| {
            format!(
                "failed to publish {} v{} to registry at {}{}",
                candidate.name,
                candidate.version,
                api.trim_end_matches("/api/v1"),
                remaining_note(&publishable, &published, index_in_list)
            )
        })?;
        print_warnings(&warnings);
        if !cx.globals.quiet {
            cx.reporter.info(&format!(
                "Uploaded {} v{} to {describe}",
                candidate.name, candidate.version
            ));
        }

        wait_for_confirmation(
            cx,
            &candidate.name,
            &candidate.version,
            registry.as_deref(),
            index.as_deref(),
            &workspace.root,
            &describe,
            &loaded,
        );
        published.push(candidate.name.clone());
    }
    Ok(())
}

/// A crate going to crates.io may not depend on crates from another registry.
fn check_registry_dependencies(candidate: &Candidate, loaded: &config::Config) -> Result<()> {
    let mut problem: Option<(String, String)> = None;
    visit_dependency_tables(&candidate.doc, |kind, _, alias, item| {
        if problem.is_some() || kind == "dev" {
            return;
        }
        let Some(registry) = item
            .as_table_like()
            .and_then(|table| table.get("registry"))
            .and_then(Item::as_str)
        else {
            return;
        };
        if registry == "crates-io" {
            return;
        }
        let name = item
            .as_table_like()
            .and_then(|table| table.get("package"))
            .and_then(Item::as_str)
            .unwrap_or(alias);
        let url = loaded
            .registries
            .get(registry)
            .and_then(|r| r.index.clone())
            .unwrap_or_else(|| registry.to_owned());
        problem = Some((name.to_owned(), url));
    });
    match problem {
        Some((dep, url)) => bail!(
            "crates cannot be published to crates.io with dependencies sourced from other\nregistries. `{dep}` needs to be published to crates.io before publishing this crate.\n(crate `{dep}` is pulled from {url})"
        ),
        None => Ok(()),
    }
}

fn remaining_note(all: &[Candidate], published: &[String], current: usize) -> String {
    let remaining: Vec<String> = all
        .iter()
        .enumerate()
        .filter(|(i, c)| *i != current && !published.contains(&c.name))
        .map(|(_, c)| format!("{} v{}", c.name, c.version))
        .collect();
    if remaining.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nnote: the following crates have not been published yet:\n  {}",
            remaining.join("\n  ")
        )
    }
}

fn print_warnings(warnings: &registry_mod::PublishWarnings) {
    if !warnings.invalid_categories.is_empty() {
        eprintln!(
            "warning: the following are not valid category slugs and were ignored: {}\n  |\n  = help: please see <https://crates.io/category_slugs> for the list of all category slugs",
            warnings.invalid_categories.join(", ")
        );
    }
    if !warnings.invalid_badges.is_empty() {
        eprintln!(
            "warning: the following are not valid badges and were ignored: {}\n  |\n  = note: either the badge type specified is unknown or a required attribute is missing\n  = help: please see <https://doc.rust-lang.org/cargo/reference/manifest.html#package-metadata> for valid badge types and their required attributes",
            warnings.invalid_badges.join(", ")
        );
    }
    for message in &warnings.other {
        eprintln!("warning: {message}");
    }
}

/// The sparse index base URL of a registry, when it has one.
fn sparse_index_url(
    registry: Option<&str>,
    index_url: Option<&str>,
    loaded: &config::Config,
) -> Option<String> {
    let configured = match (index_url, registry) {
        (Some(url), _) => Some(url.to_owned()),
        (None, Some(name)) if name != "crates-io" => {
            loaded.registries.get(name).and_then(|r| r.index.clone())
        }
        _ => return None, // crates.io: handled by `SparseIndex::open`
    }?;
    configured.strip_prefix("sparse+").map(str::to_owned)
}

/// Polls until the new version can be resolved (or the timeout expires).
#[allow(clippy::too_many_arguments)]
fn wait_for_confirmation(
    cx: &Cx,
    name: &str,
    version: &str,
    registry: Option<&str>,
    index_url: Option<&str>,
    start: &Path,
    describe: &str,
    loaded: &config::Config,
) {
    if !cx.globals.quiet {
        cx.reporter.info(&format!(
            "Waiting on `{name}` to propagate to {describe} (ctrl-c to wait asynchronously)"
        ));
    }
    let wanted = Version::parse(version).ok();
    let is_default = registry.is_none_or(|r| r == "crates-io") && index_url.is_none();
    let private_sparse = sparse_index_url(registry, index_url, loaded);
    let has_version = |versions: Vec<index::IndexVersion>| {
        versions
            .iter()
            .any(|v| v.version().ok().as_ref() == wanted.as_ref())
    };
    let started = Instant::now();
    loop {
        let available = if is_default {
            index::SparseIndex::open(false)
                .and_then(|idx| idx.versions(name))
                .map(has_version)
                .unwrap_or(false)
        } else if let Some(url) = &private_sparse {
            // The index is what dependents resolve against, so wait for it.
            index::SparseIndex::for_url(url, false)
                .and_then(|idx| idx.versions(name))
                .map(has_version)
                .unwrap_or(false)
        } else {
            registry_mod::crate_has_version(name, version, registry, index_url, start)
                .unwrap_or(false)
        };
        if available {
            if !cx.globals.quiet {
                cx.reporter
                    .info(&format!("Published {name} v{version} at {describe}"));
            }
            return;
        }
        if started.elapsed() >= CONFIRM_TIMEOUT {
            eprintln!(
                "warning: timed out waiting for `{name}` to be in {describe}\n  |\n  = note: the registry may take a while to index it; crates that depend on it can fail to resolve until then"
            );
            return;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

/// Indexes of `candidates` ordered so dependencies come first.
fn publish_order(candidates: &[Candidate]) -> Result<Vec<usize>> {
    let labels: Vec<String> = candidates
        .iter()
        .map(|c| format!("{} v{}", c.name, c.version))
        .collect();
    let deps: Vec<Vec<usize>> = candidates
        .iter()
        .enumerate()
        .map(|(own, c)| {
            dependency_names(&c.doc)
                .iter()
                .filter_map(|dep| candidates.iter().position(|other| &other.name == dep))
                .filter(|index| *index != own)
                .collect()
        })
        .collect();
    order_by_dependencies(&labels, &deps)
}

fn registry_url(name: &str, loaded: &config::Config) -> String {
    if name == "crates-io" {
        CRATES_IO_REGISTRY_URL.to_owned()
    } else {
        loaded
            .registries
            .get(name)
            .and_then(|r| r.index.clone())
            .unwrap_or_else(|| name.to_owned())
    }
}

fn str_of(item: Option<&Item>) -> Option<String> {
    item.and_then(Item::as_str).map(str::to_owned)
}

fn strings_of(item: Option<&Item>) -> Vec<String> {
    item.and_then(Item::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The JSON metadata the registry expects in the upload request.
fn prepare_transmit(
    packaged: &PackagedCrate,
    target_registry: &str,
    loaded: &config::Config,
) -> Result<Value> {
    let doc: DocumentMut = packaged.manifest_text.parse()?;
    let package = doc.get("package");
    let field = |key: &str| package.and_then(|p| p.get(key));

    let target_url = registry_url(target_registry, loaded);
    let mut deps: Vec<Value> = Vec::new();
    visit_dependency_tables(&doc, |kind, target, alias, item| {
        let table = item.as_table_like();
        let get = |key: &str| table.and_then(|t| t.get(key));
        let version_req = item
            .as_str()
            .map(str::to_owned)
            .or_else(|| str_of(get("version")))
            .unwrap_or_else(|| "*".to_owned());
        let package_name = str_of(get("package"));
        let dep_registry = str_of(get("registry")).unwrap_or_else(|| "crates-io".to_owned());
        let dep_registry_url = registry_url(&dep_registry, loaded);
        let default_features = get("default-features")
            .or_else(|| get("default_features"))
            .and_then(Item::as_bool)
            .unwrap_or(true);
        let mut dep = json!({
            "optional": get("optional").and_then(Item::as_bool).unwrap_or(false),
            "default_features": default_features,
            "name": package_name.clone().unwrap_or_else(|| alias.to_owned()),
            "features": strings_of(get("features")),
            "version_req": version_req,
            "target": target,
            "kind": kind,
        });
        if dep_registry_url != target_url {
            dep["registry"] = Value::String(dep_registry_url);
        }
        if package_name.is_some() {
            dep["explicit_name_in_toml"] = Value::String(alias.to_owned());
        }
        deps.push(dep);
    });

    let mut features: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(table) = doc.get("features").and_then(Item::as_table_like) {
        for (name, values) in table.iter() {
            features.insert(name.to_owned(), strings_of(Some(values)));
        }
    }

    let mut badges: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    if let Some(table) = doc.get("badges").and_then(Item::as_table_like) {
        for (name, values) in table.iter() {
            if let Some(values) = values.as_table_like() {
                let entries = values
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.to_owned(), v.to_owned())))
                    .collect();
                badges.insert(name.to_owned(), entries);
            }
        }
    }

    // `readme = false` disables it; no key means "look for a default file".
    let readme_file = match field("readme") {
        Some(Item::Value(toml_edit::Value::Boolean(flag))) if !*flag.value() => None,
        Some(item) => str_of(Some(item)).or_else(|| default_readme(&packaged.manifest_dir)),
        None => default_readme(&packaged.manifest_dir),
    };
    let readme = match &readme_file {
        Some(file) => Some(
            fs::read_to_string(packaged.manifest_dir.join(file)).with_context(|| {
                format!(
                    "failed to read `readme` file for package `{} v{}`",
                    packaged.name, packaged.version
                )
            })?,
        ),
        None => None,
    };
    let license_file = str_of(field("license-file"));
    if let Some(file) = &license_file
        && !packaged.manifest_dir.join(file).exists()
        && !packaged.crate_path.exists()
    {
        bail!("the license file `{file}` does not exist");
    }

    Ok(json!({
        "name": packaged.name,
        "vers": packaged.version,
        "deps": deps,
        "features": features,
        "authors": strings_of(field("authors")),
        "description": str_of(field("description")),
        "documentation": str_of(field("documentation")),
        "homepage": str_of(field("homepage")),
        "readme": readme,
        "readme_file": readme_file,
        "keywords": strings_of(field("keywords")),
        "categories": strings_of(field("categories")),
        "license": str_of(field("license")),
        "license_file": license_file,
        "repository": str_of(field("repository")),
        "badges": badges,
        "links": str_of(field("links")),
        "rust_version": str_of(field("rust-version")),
    }))
}

fn default_readme(dir: &Path) -> Option<String> {
    ["README.md", "README.txt", "README"]
        .into_iter()
        .find(|name| dir.join(name).is_file())
        .map(str::to_owned)
}
