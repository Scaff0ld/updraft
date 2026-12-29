//! `updraft vendor`: copies every non-path dependency into a directory that
//! can be used as a `directory` source.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use semver::Version;
use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, Table, value};

use crate::cli::Cmd;
use crate::graph::SourceProvider;
use crate::resolver::{DEFAULT_INDEX, PackageId, SourceId};
use crate::{config, fetch, index, lockfile, manifest, platform, resolver, store};

use super::Cx;
use super::shared::*;

const MERGED_SOURCE: &str = "vendored-sources";
const COMMENT: &str = "This file only protects against accidental modifications. It is not a security mechanism and does not protect against malicious changes.";

struct Vendored {
    id: PackageId,
    src: PathBuf,
    checksum: Option<String>,
}

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let Cmd::Vendor {
        path,
        no_delete,
        versioned_dirs,
        sync,
        respect_source_config,
        manifest_path,
    } = command
    else {
        unreachable!("`Vendor` is dispatched by its own variant")
    };

    let destination = path.unwrap_or_else(|| PathBuf::from("vendor"));
    let main = manifest_path.unwrap_or_else(|| PathBuf::from("."));

    if respect_source_config {
        let root = manifest::load_workspace(&main)?.root;
        crate::sources::apply_config(&config::load(&root).unwrap_or_default(), &root);
    } else {
        // Go straight to the original sources (crates.io, git, ...).
        crate::sources::clear();
    }

    let mut starts: Vec<PathBuf> = sync;
    starts.push(main);

    let already_existed = destination.exists();
    fs::create_dir_all(&destination)
        .with_context(|| format!("failed to create `{}`", display(&destination)))?;
    let vendor_dir = fs::canonicalize(&destination).unwrap_or_else(|_| destination.clone());

    let mut to_remove: BTreeSet<PathBuf> = BTreeSet::new();
    if !no_delete {
        for entry in fs::read_dir(&vendor_dir)?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with('.') {
                to_remove.insert(entry.path());
            }
        }
    }

    // Resolve every workspace and collect the packages to vendor.
    let mut ids: BTreeMap<PackageId, Vendored> = BTreeMap::new();
    for start in &starts {
        let (resolved, fetcher) = resolve_workspace(cx, start)
            .with_context(|| format!("failed to load lockfile for {}", display(start)))?;
        for node in resolved.nodes.values() {
            match &node.id.source {
                SourceId::Workspace(dir) | SourceId::Path(dir) => {
                    // Path crates already live in the repository: never delete them.
                    if let Ok(dir) = fs::canonicalize(dir) {
                        to_remove.remove(&dir);
                    }
                    continue;
                }
                _ => {}
            }
            if ids.contains_key(&node.id) {
                continue;
            }
            let (dir, _) = fetcher
                .source(&node.id)
                .with_context(|| format!("failed to fetch package {}", node.id))?;
            let src = match &node.id.source {
                SourceId::Git { .. } => find_git_package(&dir, &node.id.name)?,
                _ => dir,
            };
            ids.insert(
                node.id.clone(),
                Vendored {
                    id: node.id.clone(),
                    src,
                    checksum: node.checksum.clone(),
                },
            );
        }
    }

    // The same name+version cannot come from two different sources.
    let mut versions: BTreeMap<&str, BTreeMap<&Version, &SourceId>> = BTreeMap::new();
    for id in ids.keys() {
        let map = versions.entry(&id.name).or_default();
        if let Some(previous) = map.get(&id.version) {
            bail!(
                "found duplicate version of package `{} v{}` vendored from two sources:\n\n\tsource 1: {}\n\tsource 2: {}",
                id.name,
                id.version,
                previous,
                id.source
            );
        }
        map.insert(&id.version, &id.source);
    }

    let mut sources: BTreeSet<SourceId> = BTreeSet::new();
    for vendored in ids.values() {
        let id = &vendored.id;
        let max_version = versions[id.name.as_str()]
            .keys()
            .next_back()
            .map(|v| (*v).clone())
            .unwrap_or_else(|| id.version.clone());
        let suffixed = versioned_dirs || id.version != max_version;
        let dir_name = if suffixed {
            format!("{}-{}", id.name, id.version)
        } else {
            id.name.clone()
        };
        sources.insert(id.source.clone());
        let dst = vendor_dir.join(&dir_name);
        to_remove.remove(&dst);
        let checksum_file = dst.join(".cargo-checksum.json");
        let is_registry = matches!(id.source, SourceId::Registry { .. });
        // Registry versions are immutable: do not copy them twice.
        if suffixed && is_registry && checksum_file.exists() {
            continue;
        }
        if !cx.globals.quiet {
            cx.reporter.info(&format!(
                "Vendoring {} v{} ({}) to {}",
                id.name,
                id.version,
                display(&vendored.src),
                display(&dst)
            ));
        }
        let _ = fs::remove_dir_all(&dst);
        let is_git = matches!(id.source, SourceId::Git { .. });
        let files = copy_package(&vendored.src, &dst, is_git)
            .with_context(|| format!("failed to copy vendored sources for {id}"))?;
        let json = serde_json::json!({
            "$comment": COMMENT,
            "package": vendored.checksum,
            "files": files,
        });
        fs::write(&checksum_file, json.to_string())
            .with_context(|| format!("failed to write `{}`", display(&checksum_file)))?;
        // Lets Updraft map a git dependency back to its vendored copy.
        if let SourceId::Git { url, rev } = &id.source {
            let provenance = serde_json::json!({ "git": url, "rev": rev });
            fs::write(dst.join(".updraft-vendor.json"), provenance.to_string())?;
        }
    }

    for path in to_remove {
        if path.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }

    if sources.is_empty() {
        if !already_existed {
            let _ = fs::remove_dir(&vendor_dir);
        }
        if !cx.globals.quiet {
            eprintln!("There is no dependency to vendor in this project.");
        }
        return Ok(());
    }
    if !cx.globals.quiet {
        eprint!(
            "To use vendored sources, add this to your .updraft/config.toml for this project:\n\n"
        );
        print!("{}", config_snippet(&sources, &destination));
    }
    Ok(())
}

/// Resolve (and fetch) one workspace, writing `Updraft.lock` when missing.
fn resolve_workspace(cx: &Cx, start: &Path) -> Result<(resolver::Resolve, fetch::Fetcher)> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let workspace = manifest::load_workspace(start)?;
    let offline = globals.offline || globals.frozen;
    let locked = globals.locked || globals.frozen;
    let lock_path = workspace.root.join(lockfile::FILE_NAME);
    let previous = super::fetch::lockfile_or_check(&lock_path, locked)?;
    let index = index::open(offline)?;
    let store = store::Store::open()?;
    let git = Arc::new(fetch::GitFetcher::new(
        store.clone(),
        offline,
        reporter.clone(),
    ));
    let options = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
    let resolved = resolver::resolve(&workspace, &index, previous.as_ref(), &options)?;
    if !locked && previous.is_none() {
        lockfile::Lockfile::from_resolve(&resolved).save(&lock_path)?;
    }
    let fetcher = fetch::Fetcher::new(store, offline, &resolved, reporter.clone());
    fetcher.ensure_sources(&resolved)?;
    Ok((resolved, fetcher))
}

/// A git checkout may hold several crates: find the one named `name`.
fn find_git_package(root: &Path, name: &str) -> Result<PathBuf> {
    fn package_name(dir: &Path) -> Option<String> {
        let text = fs::read_to_string(dir.join("Cargo.toml")).ok()?;
        let doc: DocumentMut = text.parse().ok()?;
        doc.get("package")?.get("name")?.as_str().map(str::to_owned)
    }
    fn search(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
        if package_name(dir).as_deref() == Some(name) {
            return Some(dir.to_path_buf());
        }
        if depth == 0 {
            return None;
        }
        for entry in fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir()
                && file_name != ".git"
                && file_name != "target"
                && let Some(found) = search(&path, name, depth - 1)
            {
                return Some(found);
            }
        }
        None
    }
    search(root, name, 4)
        .with_context(|| format!("could not find package `{name}` in `{}`", display(root)))
}

/// Files that never go into the vendor directory.
fn vendor_this(relative: &Path) -> bool {
    if relative
        .components()
        .any(|component| component.as_os_str() == ".git")
    {
        return false;
    }
    relative != Path::new(".cargo-ok")
}

fn collect_files(root: &Path, dir: &Path, skip_target: bool, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if !vendor_this(&relative) {
            continue;
        }
        if path.is_dir() {
            if skip_target && relative == Path::new("target") {
                continue;
            }
            collect_files(root, &path, skip_target, out)?;
        } else {
            out.push(relative);
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Copies the package and returns `relative path -> sha256`.
fn copy_package(src: &Path, dst: &Path, is_git: bool) -> Result<BTreeMap<String, String>> {
    let mut files = Vec::new();
    collect_files(src, src, is_git, &mut files)?;
    let mut checksums = BTreeMap::new();
    for relative in files {
        let from = src.join(&relative);
        let to = relative
            .iter()
            .fold(dst.to_path_buf(), |acc, part| acc.join(part));
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        // Git manifests are not normalized like published ones, so resolve
        // `workspace = true` inheritance before vendoring them.
        let bytes = if is_git && relative == Path::new("Cargo.toml") {
            manifest::normalize::normalize(&from, false)?
                .text
                .into_bytes()
        } else {
            fs::read(&from).with_context(|| format!("failed to read `{}`", display(&from)))?
        };
        fs::write(&to, &bytes).with_context(|| format!("failed to write `{}`", display(&to)))?;
        if let Ok(metadata) = fs::metadata(&from) {
            let _ = fs::set_permissions(&to, metadata.permissions());
        }
        checksums.insert(
            relative.to_string_lossy().replace('\\', "/"),
            sha256_hex(&bytes),
        );
    }
    Ok(checksums)
}

/// The `[source]` tables printed at the end, as cargo does.
fn config_snippet(sources: &BTreeSet<SourceId>, destination: &Path) -> String {
    let mut doc = DocumentMut::new();
    let mut root = Table::new();
    root.set_implicit(true);
    for source in sources {
        let mut table = Table::new();
        let name = match source {
            SourceId::Registry { index } if index == DEFAULT_INDEX => "crates-io".to_owned(),
            SourceId::Registry { index } => {
                table["registry"] = value(index.as_str());
                index.clone()
            }
            SourceId::Git { url, rev } => {
                table["git"] = value(url.as_str());
                if let Some(tag) = rev.strip_prefix("tag:") {
                    table["tag"] = value(tag);
                } else if let Some(branch) = rev.strip_prefix("branch:") {
                    table["branch"] = value(branch);
                } else if !rev.is_empty() {
                    table["rev"] = value(rev.as_str());
                }
                url.clone()
            }
            _ => continue,
        };
        table["replace-with"] = value(MERGED_SOURCE);
        root.insert(&name, Item::Table(table));
    }
    let mut merged = Table::new();
    merged["directory"] = value(destination.to_string_lossy().replace('\\', "/"));
    root.insert(MERGED_SOURCE, Item::Table(merged));
    doc.insert("source", Item::Table(root));
    doc.to_string()
}
