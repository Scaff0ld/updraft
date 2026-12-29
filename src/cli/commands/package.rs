//! `updraft package`: builds the `.crate` archive of one or more workspace
//! members (file selection, normalized manifest, lockfile, VCS info) and
//! verifies that it compiles.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use flate2::{Compression, GzBuilder, read::GzDecoder};
use toml_edit::{DocumentMut, Item};

use crate::cli::{Cmd, CommonBuildArgs, TargetSelectionArgs};
use crate::resolver::{DEFAULT_INDEX, PackageId, SourceId};
use crate::{config, index, lockfile, manifest, platform, resolver, store};

use super::Cx;
use super::shared::*;

const ORIGINAL_MANIFEST_FILE: &str = "Cargo.toml.orig";
const VCS_INFO_FILE: &str = ".cargo_vcs_info.json";
const GENERATED_MTIME: u64 = 1153704088;

/// What `package` (and `publish`) should do.
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageRequest {
    pub start: Option<PathBuf>,
    pub allow_dirty: bool,
    pub list: bool,
    pub verify: bool,
    pub check_metadata: bool,
    pub include_lockfile: bool,
    pub registry: Option<String>,
    pub index: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct PackagedCrate {
    pub name: String,
    pub version: String,
    pub crate_path: PathBuf,
    /// Normalized `Cargo.toml` stored in the archive (publish metadata source).
    pub manifest_text: String,
    pub manifest_dir: PathBuf,
}

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let Cmd::Package {
        path,
        allow_dirty,
        list,
        no_verify,
        no_metadata,
        exclude_lockfile,
        registry,
        index,
        common,
    } = command
    else {
        unreachable!("`Package` is dispatched by its own variant")
    };

    let request = PackageRequest {
        start: path,
        allow_dirty,
        list,
        verify: !no_verify,
        check_metadata: !no_metadata,
        include_lockfile: !exclude_lockfile,
        registry,
        index,
    };
    let start = common
        .manifest_path
        .clone()
        .or_else(|| request.start.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    reset_overlay(&target_root_for(&workspace.root, &common, &loaded));
    package_workspace(cx, &common, &request)?;
    Ok(())
}

pub(crate) fn package_workspace(
    cx: &Cx,
    common: &CommonBuildArgs,
    request: &PackageRequest,
) -> Result<Vec<PackagedCrate>> {
    let start = common
        .manifest_path
        .clone()
        .or_else(|| request.start.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = absolute_target(
        &workspace.root,
        common
            .target_dir
            .clone()
            .or_else(|| loaded.build.target_dir.clone()),
    );
    let selected = select_workspace_packages(
        &workspace,
        &common.package,
        common.workspace,
        &common.exclude,
    )?;
    if selected.is_empty() {
        bail!("no packages to package in this workspace");
    }

    crate::sources::apply_config(&loaded, &workspace.root);

    // Package dependencies first: dependents are verified against the
    // already packaged siblings (served by the overlay), not the registry.
    let mut names: Vec<String> = Vec::new();
    let mut docs: Vec<DocumentMut> = Vec::new();
    for package in &selected {
        let text =
            manifest::normalize::normalize(&package.manifest_dir.join("Cargo.toml"), false)?.text;
        docs.push(text.parse()?);
        names.push(package.name.clone());
    }
    let deps: Vec<Vec<usize>> = docs
        .iter()
        .enumerate()
        .map(|(own, doc)| {
            dependency_names(doc)
                .iter()
                .filter_map(|dep| names.iter().position(|name| name == dep))
                .filter(|index| *index != own)
                .collect()
        })
        .collect();
    let order = order_by_dependencies(&names, &deps)?;

    let overlay_dir = overlay_dir(&target_root);
    fs::create_dir_all(&overlay_dir)
        .with_context(|| format!("failed to create `{}`", display(&overlay_dir)))?;
    let _overlay = crate::sources::OverlayGuard::set(&overlay_dir);
    let registry_index = lock_registry_index(request, &loaded);

    let mut checksums: BTreeMap<String, String> = BTreeMap::new();
    let mut out = Vec::new();
    for index in order {
        out.extend(package_one(PackageOneArgs {
            cx,
            common,
            request,
            package: selected[index],
            target_root: &target_root,
            overlay: &overlay_dir,
            registry_index: &registry_index,
            checksums: &mut checksums,
        })?);
    }
    Ok(out)
}

/// Where freshly packaged crates are unpacked so dependents can use them.
pub(crate) fn overlay_dir(target_root: &Path) -> PathBuf {
    target_root.join("package").join("tmp-registry")
}

/// Starts a packaging session with an empty overlay.
pub(crate) fn reset_overlay(target_root: &Path) {
    let _ = fs::remove_dir_all(overlay_dir(target_root));
}

pub(crate) fn target_root_for(
    workspace_root: &Path,
    common: &CommonBuildArgs,
    loaded: &config::Config,
) -> PathBuf {
    absolute_target(
        workspace_root,
        common
            .target_dir
            .clone()
            .or_else(|| loaded.build.target_dir.clone()),
    )
}

/// Registry index recorded in the packaged `Cargo.lock` for local siblings.
fn lock_registry_index(request: &PackageRequest, loaded: &config::Config) -> String {
    if let Some(index) = &request.index {
        return index.clone();
    }
    request
        .registry
        .as_deref()
        .filter(|name| *name != "crates-io")
        .and_then(|name| loaded.registries.get(name))
        .and_then(|registry| registry.index.clone())
        .unwrap_or_else(|| DEFAULT_INDEX.to_owned())
}

const DEP_SECTIONS: [(&str, &str); 3] = [
    ("dependencies", "normal"),
    ("dev-dependencies", "dev"),
    ("build-dependencies", "build"),
];

/// Names of the crates a manifest depends on (after normalization).
pub(super) fn dependency_names(doc: &DocumentMut) -> Vec<String> {
    let mut names = Vec::new();
    visit_dependency_tables(doc, |_, _, alias, item| {
        let real = item
            .as_table_like()
            .and_then(|table| table.get("package"))
            .and_then(Item::as_str)
            .unwrap_or(alias);
        names.push(real.to_owned());
    });
    names
}

/// Calls `f(kind, target, alias, spec)` for every dependency declaration,
/// including the `[target.*]` ones.
pub(super) fn visit_dependency_tables(
    doc: &DocumentMut,
    mut f: impl FnMut(&str, Option<&str>, &str, &Item),
) {
    let mut visit = |table: &dyn toml_edit::TableLike, target: Option<&str>| {
        for (section, kind) in DEP_SECTIONS {
            if let Some(deps) = table.get(section).and_then(Item::as_table_like) {
                for (alias, item) in deps.iter() {
                    f(kind, target, alias, item);
                }
            }
        }
    };
    visit(doc.as_table(), None);
    if let Some(targets) = doc.get("target").and_then(Item::as_table_like) {
        for (cfg, table) in targets.iter() {
            if let Some(table) = table.as_table_like() {
                visit(table, Some(cfg));
            }
        }
    }
}

/// Indexes ordered so every item comes after the ones it depends on.
pub(super) fn order_by_dependencies(labels: &[String], deps: &[Vec<usize>]) -> Result<Vec<usize>> {
    let mut order = Vec::new();
    let mut done = vec![false; labels.len()];
    while order.len() < labels.len() {
        let ready: Vec<usize> = (0..labels.len())
            .filter(|i| !done[*i] && deps[*i].iter().all(|d| done[*d]))
            .collect();
        if ready.is_empty() {
            let members: Vec<&str> = (0..labels.len())
                .filter(|i| !done[*i])
                .map(|i| labels[i].as_str())
                .collect();
            bail!(
                "circular dependency detected while packaging {}\nhelp: to break a cycle between dev-dependencies and other dependencies, remove the version field on the dev-dependency so it will be implicitly stripped on publish",
                members.join(" and ")
            );
        }
        for i in ready {
            done[i] = true;
            order.push(i);
        }
    }
    Ok(order)
}

fn absolute_target(root: &Path, dir: Option<PathBuf>) -> PathBuf {
    match dir {
        Some(dir) if dir.is_absolute() => dir,
        Some(dir) => root.join(dir),
        None => root.join("target"),
    }
}

struct ArchiveFile {
    rel: String,
    contents: Contents,
}

enum Contents {
    OnDisk(PathBuf),
    Generated(Vec<u8>),
}

struct PackageOneArgs<'a, 'b> {
    cx: &'a Cx<'b>,
    common: &'a CommonBuildArgs,
    request: &'a PackageRequest,
    package: &'a manifest::Package,
    target_root: &'a Path,
    overlay: &'a Path,
    registry_index: &'a str,
    checksums: &'a mut BTreeMap<String, String>,
}

fn package_one(args: PackageOneArgs<'_, '_>) -> Result<Option<PackagedCrate>> {
    let PackageOneArgs {
        cx,
        common,
        request,
        package,
        target_root,
        overlay,
        registry_index,
        checksums,
    } = args;
    let manifest_path = package.manifest_dir.join("Cargo.toml");
    let original = fs::read(&manifest_path)
        .with_context(|| format!("failed to read `{}`", display(&manifest_path)))?;
    let normalized = manifest::normalize::normalize(&manifest_path, true)
        .with_context(|| format!("failed to verify manifest at `{}`", display(&manifest_path)))?;
    let doc: DocumentMut = normalized
        .text
        .parse()
        .context("failed to parse the normalized manifest")?;

    if request.check_metadata {
        check_metadata(&doc, request);
    }
    let has_include = string_list(doc.get("package"), "include");
    let has_exclude = string_list(doc.get("package"), "exclude");
    if !has_include.is_empty() && !has_exclude.is_empty() {
        eprintln!(
            "warning: both package.include and package.exclude are specified; the exclude list will be ignored"
        );
    }

    let git = GitContext::discover(&package.manifest_dir);
    let mut files = list_files(
        &package.manifest_dir,
        &doc,
        git.as_ref(),
        &normalized.extra_files,
    )?;
    let vcs_info = match &git {
        Some(git) => git.check_state(&files, request.allow_dirty)?,
        None => None,
    };

    // Assemble the archive entries.
    let mut archive: BTreeMap<String, ArchiveFile> = BTreeMap::new();
    for rel in files.drain(..) {
        match rel.as_str() {
            "Cargo.lock" | "Cargo.toml" => continue,
            VCS_INFO_FILE | ORIGINAL_MANIFEST_FILE => {
                bail!("invalid inclusion of reserved file name {rel} in package source")
            }
            _ => {}
        }
        check_filename(&rel)?;
        archive.insert(
            rel.clone(),
            ArchiveFile {
                contents: Contents::OnDisk(package.manifest_dir.join(&rel)),
                rel,
            },
        );
    }
    for (source, name) in &normalized.extra_files {
        archive.insert(
            name.clone(),
            ArchiveFile {
                rel: name.clone(),
                contents: Contents::OnDisk(source.clone()),
            },
        );
    }
    let mut generated = |rel: &str, bytes: Vec<u8>| {
        archive.insert(
            rel.to_owned(),
            ArchiveFile {
                rel: rel.to_owned(),
                contents: Contents::Generated(bytes),
            },
        );
    };
    generated("Cargo.toml", normalized.text.clone().into_bytes());
    generated(ORIGINAL_MANIFEST_FILE, original);
    if request.include_lockfile && has_bin_or_example(&package.manifest_dir, &doc) {
        let lock = build_lock(cx, package, checksums, registry_index)?;
        generated("Cargo.lock", lock.into_bytes());
    }
    if let Some(info) = vcs_info {
        generated(VCS_INFO_FILE, serde_json::to_vec_pretty(&info)?);
    }

    if request.list {
        for name in archive.keys() {
            println!("{name}");
        }
        return Ok(None);
    }

    let id = format!("{}-{}", package.name, package.version);
    let package_dir = target_root.join("package");
    fs::create_dir_all(&package_dir)
        .with_context(|| format!("failed to create `{}`", display(&package_dir)))?;
    let crate_path = package_dir.join(format!("{id}.crate"));
    let tmp_path = package_dir.join(format!("{id}.crate.tmp"));

    if !cx.globals.quiet {
        cx.reporter.info(&format!(
            "Packaging {} v{} ({})",
            package.name,
            package.version,
            display(&package.manifest_dir)
        ));
    }
    let filecount = archive.len();
    let uncompressed = write_archive(&tmp_path, &id, archive)
        .context("failed to prepare local package for uploading")?;
    fs::rename(&tmp_path, &crate_path)
        .with_context(|| format!("failed to write `{}`", display(&crate_path)))?;
    let compressed = fs::metadata(&crate_path).map(|m| m.len()).unwrap_or(0);
    if !cx.globals.quiet {
        cx.reporter.info(&format!(
            "Packaged {filecount} files, {} ({} compressed)",
            human_bytes(uncompressed),
            human_bytes(compressed)
        ));
    }

    if request.verify {
        verify(cx, common, &crate_path, &package_dir, &id, package)?;
    }
    // Dependents (verified later) see this crate as if it were published.
    let checksum = add_to_overlay(&crate_path, overlay, &id)?;
    checksums.insert(id.clone(), checksum);

    Ok(Some(PackagedCrate {
        name: package.name.clone(),
        version: package.version.clone(),
        crate_path,
        manifest_text: normalized.text,
        manifest_dir: package.manifest_dir.clone(),
    }))
}

fn string_list(package: Option<&Item>, key: &str) -> Vec<String> {
    package
        .and_then(|package| package.get(key))
        .and_then(Item::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn check_metadata(doc: &DocumentMut, request: &PackageRequest) {
    let field = |key: &str| {
        doc.get("package")
            .and_then(|package| package.get(key))
            .and_then(Item::as_str)
            .is_some_and(|value| !value.is_empty())
    };
    let mut missing: Vec<&str> = Vec::new();
    if !field("description") {
        missing.push("description");
    }
    if !field("license") && !field("license-file") {
        missing.push("license");
        missing.push("license-file");
    }
    if !field("documentation") && !field("homepage") && !field("repository") {
        missing.push("documentation");
        missing.push("homepage");
        missing.push("repository");
    }
    // Only crates.io expects this metadata.
    let crates_io = request.index.is_none()
        && request
            .registry
            .as_deref()
            .is_none_or(|registry| registry == "crates-io");
    if missing.is_empty() || !crates_io {
        return;
    }
    let (last, rest) = missing.split_last().expect("not empty");
    let mut things = rest.join(", ");
    if !things.is_empty() {
        things.push_str(" or ");
    }
    things.push_str(last);
    eprintln!(
        "warning: manifest has no {things}\n  |\n  = note: see https://doc.rust-lang.org/cargo/reference/manifest.html#package-metadata for more info"
    );
}

fn check_filename(rel: &str) -> Result<()> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if let Some(c) = ['<', '>', ':', '"', '|', '?', '*', '\\']
        .iter()
        .find(|c| name.contains(**c))
    {
        bail!("cannot package a filename with a special character `{c}`: {rel}");
    }
    Ok(())
}

fn has_bin_or_example(dir: &Path, doc: &DocumentMut) -> bool {
    doc.get("bin").is_some()
        || doc.get("example").is_some()
        || dir.join("src/main.rs").is_file()
        || dir.join("src/bin").is_dir()
        || dir.join("examples").is_dir()
}

/// Files that go into the archive, relative to the package root, `/`-separated.
fn list_files(
    root: &Path,
    doc: &DocumentMut,
    git: Option<&GitContext>,
    extra: &[(PathBuf, String)],
) -> Result<Vec<String>> {
    let mut candidates: Vec<String> = match git {
        Some(git) => git.list_files()?,
        None => {
            let mut out = Vec::new();
            walk(root, root, &mut out, &mut Vec::new())?;
            out
        }
    };
    candidates.retain(|rel| {
        let first = rel.split('/').next().unwrap_or("");
        first != "target" || rel.split('/').count() == 1
    });
    // Never descend into nested packages or `.git`.
    let nested = nested_package_dirs(root, &candidates);
    candidates.retain(|rel| {
        !rel.split('/').any(|part| part == ".git")
            && !nested.iter().any(|dir| rel.starts_with(&format!("{dir}/")))
    });

    let package = doc.get("package");
    let include = string_list(package, "include");
    let exclude = string_list(package, "exclude");
    let forced: BTreeSet<String> = forced_files(root, doc)
        .into_iter()
        .chain(extra.iter().map(|(_, name)| name.clone()))
        .collect();

    let include_patterns: Vec<Pattern> = include.iter().filter_map(|p| Pattern::parse(p)).collect();
    let exclude_patterns: Vec<Pattern> = exclude.iter().filter_map(|p| Pattern::parse(p)).collect();

    let mut selected: Vec<String> = candidates
        .into_iter()
        .filter(|rel| {
            if forced.contains(rel) {
                return true;
            }
            if !include_patterns.is_empty() {
                return decide(&include_patterns, rel, false) == Some(true);
            }
            decide(&exclude_patterns, rel, false) != Some(true)
        })
        .collect();
    for rel in &forced {
        if root.join(rel).is_file() && !selected.contains(rel) {
            selected.push(rel.clone());
        }
    }
    selected.sort();
    selected.dedup();
    Ok(selected)
}

/// Files that are always packaged: readme, license file, build script and
/// the sources of the declared targets.
fn forced_files(root: &Path, doc: &DocumentMut) -> Vec<String> {
    let mut out = Vec::new();
    let package = doc.get("package");
    for key in ["readme", "license-file"] {
        if let Some(path) = package.and_then(|p| p.get(key)).and_then(Item::as_str) {
            out.push(path.replace('\\', "/"));
        }
    }
    match package.and_then(|p| p.get("build")) {
        Some(item) => {
            if let Some(path) = item.as_str() {
                out.push(path.to_owned());
            }
        }
        None => {
            if root.join("build.rs").is_file() {
                out.push("build.rs".to_owned());
            }
        }
    }
    for key in ["lib", "bin", "example", "test", "bench"] {
        let Some(item) = doc.get(key) else { continue };
        let mut paths = Vec::new();
        if let Some(table) = item.as_table_like() {
            paths.extend(table.get("path").and_then(Item::as_str).map(str::to_owned));
        }
        if let Some(array) = item.as_array_of_tables() {
            for table in array.iter() {
                paths.extend(table.get("path").and_then(Item::as_str).map(str::to_owned));
            }
        }
        out.extend(paths);
    }
    for default in ["src/lib.rs", "src/main.rs"] {
        if root.join(default).is_file() {
            out.push(default.to_owned());
        }
    }
    out
}

/// `.gitignore` patterns found in one directory.
struct IgnoreLevel {
    /// Directory relative to the package root (`""` for the root).
    dir: String,
    patterns: Vec<Pattern>,
}

fn is_ignored(levels: &[IgnoreLevel], rel: &str, is_dir: bool) -> bool {
    let mut result = None;
    for level in levels {
        let inner = if level.dir.is_empty() {
            Some(rel)
        } else {
            rel.strip_prefix(&format!("{}/", level.dir))
        };
        if let Some(inner) = inner
            && let Some(decision) = decide(&level.patterns, inner, is_dir)
        {
            result = Some(decision);
        }
    }
    result == Some(true)
}

/// Walks the package directory honoring `.gitignore` files, for packages that
/// are not inside a git repository (or when git is unavailable).
fn walk(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    levels: &mut Vec<IgnoreLevel>,
) -> Result<()> {
    let mut pushed = false;
    if let Ok(text) = fs::read_to_string(dir.join(".gitignore")) {
        let rel = dir
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        levels.push(IgnoreLevel {
            dir: rel,
            patterns: text.lines().filter_map(Pattern::parse).collect(),
        });
        pushed = true;
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("failed to read `{}`", display(dir)))?
        .flatten()
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" || (dir == root && name == "target") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let is_dir = path.is_dir();
        if is_ignored(levels, &rel, is_dir) {
            continue;
        }
        if is_dir {
            walk(root, &path, out, levels)?;
        } else {
            out.push(rel);
        }
    }
    if pushed {
        levels.pop();
    }
    Ok(())
}

/// Directories (relative, `/`-separated) below `root` that hold their own
/// `Cargo.toml`.
fn nested_package_dirs(root: &Path, files: &[String]) -> BTreeSet<String> {
    let mut dirs = BTreeSet::new();
    for rel in files {
        let parts: Vec<&str> = rel.split('/').collect();
        for end in 1..parts.len() {
            let dir = parts[..end].join("/");
            if dirs.contains(&dir) {
                continue;
            }
            if root.join(&dir).join("Cargo.toml").is_file() {
                dirs.insert(dir);
            }
        }
    }
    dirs
}

struct Pattern {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

impl Pattern {
    fn parse(raw: &str) -> Option<Self> {
        let mut text = raw.trim();
        if text.is_empty() || text.starts_with('#') {
            return None;
        }
        let negated = text.starts_with('!');
        if negated {
            text = &text[1..];
        }
        let dir_only = text.ends_with('/');
        let text = text.trim_end_matches('/');
        let anchored = text.contains('/');
        let text = text.trim_start_matches('/');
        if text.is_empty() {
            return None;
        }
        Some(Self {
            negated,
            dir_only,
            anchored,
            segments: text.split('/').map(str::to_owned).collect(),
        })
    }

    fn matches(&self, components: &[&str], last_is_dir: bool) -> bool {
        for end in 1..=components.len() {
            let is_dir = end < components.len() || last_is_dir;
            if self.dir_only && !is_dir {
                continue;
            }
            let candidate = &components[..end];
            if self.anchored {
                if glob_segments(&self.segments, candidate) {
                    return true;
                }
            } else if glob_segment(&self.segments[0], candidate[end - 1]) {
                return true;
            }
        }
        false
    }
}

/// `Some(true)`: last matching pattern is positive, `Some(false)`: negated,
/// `None`: nothing matched.
fn decide(patterns: &[Pattern], rel: &str, is_dir: bool) -> Option<bool> {
    let components: Vec<&str> = rel.split('/').collect();
    let mut result = None;
    for pattern in patterns {
        if pattern.matches(&components, is_dir) {
            result = Some(!pattern.negated);
        }
    }
    result
}

fn glob_segments(pattern: &[String], components: &[&str]) -> bool {
    match pattern.split_first() {
        None => components.is_empty(),
        Some((first, rest)) if first == "**" => {
            (0..=components.len()).any(|skip| glob_segments(rest, &components[skip..]))
        }
        Some((first, rest)) => {
            !components.is_empty()
                && glob_segment(first, components[0])
                && glob_segments(rest, &components[1..])
        }
    }
}

fn glob_segment(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some(('*', rest)) => (0..=t.len()).any(|skip| go(rest, &t[skip..])),
            Some(('?', rest)) => !t.is_empty() && go(rest, &t[1..]),
            Some(('[', rest)) => {
                let Some(close) = rest.iter().position(|c| *c == ']') else {
                    return !t.is_empty() && t[0] == '[' && go(rest, &t[1..]);
                };
                if t.is_empty() {
                    return false;
                }
                let class = &rest[..close];
                let (negate, class) = match class.first() {
                    Some('!') | Some('^') => (true, &class[1..]),
                    _ => (false, class),
                };
                let mut hit = false;
                let mut i = 0;
                while i < class.len() {
                    if i + 2 < class.len() && class[i + 1] == '-' {
                        hit |= class[i] <= t[0] && t[0] <= class[i + 2];
                        i += 3;
                    } else {
                        hit |= class[i] == t[0];
                        i += 1;
                    }
                }
                hit != negate && go(&rest[close + 1..], &t[1..])
            }
            Some((c, rest)) => !t.is_empty() && t[0] == *c && go(rest, &t[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

struct GitContext {
    dir: PathBuf,
    /// Package path inside the repository (`sub/dir/`, empty at the root).
    prefix: String,
}

fn git_output(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

impl GitContext {
    fn discover(dir: &Path) -> Option<Self> {
        let prefix = git_output(dir, &["rev-parse", "--show-prefix"])?;
        // `Cargo.toml` ignored by git means the repository is unrelated.
        if git_output(dir, &["check-ignore", "-q", "Cargo.toml"]).is_some() {
            return None;
        }
        Some(Self {
            dir: dir.to_path_buf(),
            prefix: String::from_utf8_lossy(&prefix).trim().to_owned(),
        })
    }

    fn list_files(&self) -> Result<Vec<String>> {
        let raw = git_output(
            &self.dir,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )
        .context("failed to list files with `git ls-files`")?;
        let mut files: Vec<String> = raw
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .filter(|rel| self.dir.join(rel).is_file())
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn check_state(
        &self,
        files: &[String],
        allow_dirty: bool,
    ) -> Result<Option<serde_json::Value>> {
        let status = git_output(
            &self.dir,
            &[
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=all",
                "--",
                ".",
            ],
        )
        .unwrap_or_default();
        let included: BTreeSet<String> = files
            .iter()
            .map(|rel| format!("{}{rel}", self.prefix))
            .collect();
        let mut dirty_files: Vec<String> = Vec::new();
        let mut tokens = status.split(|byte| *byte == 0).filter(|t| !t.is_empty());
        while let Some(token) = tokens.next() {
            let text = String::from_utf8_lossy(token).into_owned();
            if text.len() < 4 {
                continue;
            }
            let code = &text[..2];
            let path = text[3..].to_owned();
            if code.starts_with('R') || code.starts_with('C') {
                tokens.next(); // original path
            }
            if included.contains(&path) {
                dirty_files.push(path);
            }
        }
        dirty_files.sort();
        let dirty = !dirty_files.is_empty();
        if dirty && !allow_dirty {
            bail!(
                "{} files in the working directory contain changes that were not yet committed into git:\n\n{}\n\nto proceed despite this and include the uncommitted changes, pass the `--allow-dirty` flag",
                dirty_files.len(),
                dirty_files.join("\n")
            );
        }
        let Some(head) = git_output(&self.dir, &["rev-parse", "HEAD"]) else {
            return Ok(None);
        };
        let sha1 = String::from_utf8_lossy(&head).trim().to_owned();
        let mut git = serde_json::json!({ "sha1": sha1 });
        if dirty {
            git["dirty"] = serde_json::Value::Bool(true);
        }
        Ok(Some(serde_json::json!({
            "git": git,
            "path_in_vcs": self.prefix.trim_end_matches('/'),
        })))
    }
}

fn write_archive(
    path: &Path,
    base_name: &str,
    files: BTreeMap<String, ArchiveFile>,
) -> Result<u64> {
    let file =
        fs::File::create(path).with_context(|| format!("failed to create `{}`", display(path)))?;
    let encoder = GzBuilder::new()
        .filename(format!("{base_name}.crate"))
        .write(file, Compression::best());
    let mut builder = tar::Builder::new(encoder);
    builder.sparse(false);
    let mut size = 0u64;
    for (_, entry) in files {
        let archive_path = format!("{base_name}/{}", entry.rel);
        let mut header = tar::Header::new_gnu();
        match entry.contents {
            Contents::OnDisk(disk) => {
                let mut source = fs::File::open(&disk).with_context(|| {
                    format!("failed to open for archiving: `{}`", display(&disk))
                })?;
                let metadata = source.metadata()?;
                header.set_metadata_in_mode(&metadata, tar::HeaderMode::Deterministic);
                header.set_cksum();
                builder
                    .append_data(&mut header, &archive_path, &mut source)
                    .with_context(|| format!("could not archive source file `{}`", entry.rel))?;
                size += metadata.len();
            }
            Contents::Generated(bytes) => {
                header.set_entry_type(tar::EntryType::file());
                header.set_mode(0o644);
                header.set_size(bytes.len() as u64);
                header.set_mtime(GENERATED_MTIME);
                header.set_cksum();
                builder
                    .append_data(&mut header, &archive_path, bytes.as_slice())
                    .with_context(|| format!("could not archive source file `{}`", entry.rel))?;
                size += bytes.len() as u64;
            }
        }
    }
    builder.into_inner()?.finish()?;
    Ok(size)
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1}{}", UNITS[unit])
}

fn verify(
    cx: &Cx,
    common: &CommonBuildArgs,
    crate_path: &Path,
    package_dir: &Path,
    id: &str,
    package: &manifest::Package,
) -> Result<()> {
    if !cx.globals.quiet {
        cx.reporter.info(&format!(
            "Verifying {} v{} ({})",
            package.name,
            package.version,
            display(&package.manifest_dir)
        ));
    }
    let unpacked = package_dir.join(id);
    if unpacked.exists() {
        fs::remove_dir_all(&unpacked)
            .with_context(|| format!("failed to remove `{}`", display(&unpacked)))?;
    }
    let file = fs::File::open(crate_path)?;
    let mut archive = tar::Archive::new(GzDecoder::new(file));
    archive.set_preserve_mtime(false);
    archive
        .unpack(package_dir)
        .with_context(|| format!("failed to unpack `{}`", display(crate_path)))?;

    let mut settings = settings_from_common(common, false, false, cx.globals);
    settings.packages.clear();
    settings.workspace = false;
    settings.exclude.clear();
    settings.manifest_path = None;
    // The packaged crate has no lockfile of its own and its own target dir
    // keeps it from clashing with the original package's artifacts.
    settings.locked = false;
    settings.frozen = false;
    settings.unit_graph = false;
    settings.timings = false;
    settings.future_incompat_report = false;
    settings.target_dir = Some(package_dir.join("verify-target"));
    let (selection, name_filter) = selection_from_build_args(&TargetSelectionArgs::default());
    build_project(
        Some(unpacked),
        &settings,
        selection,
        &name_filter,
        &cx.reporter,
    )
    .with_context(|| format!("failed to verify package tarball `{id}`"))?;
    Ok(())
}

fn lock_source(source: &SourceId) -> Option<String> {
    match source {
        SourceId::Workspace(_) | SourceId::Path(_) => None,
        SourceId::Registry { index } if index == DEFAULT_INDEX => {
            Some("registry+https://github.com/rust-lang/crates.io-index".to_owned())
        }
        SourceId::Registry { index } if index.starts_with("sparse+") => Some(index.clone()),
        SourceId::Registry { index } => Some(format!("registry+{index}")),
        SourceId::Git { url, rev } => Some(match rev.split_once(':') {
            Some(("tag", tag)) => format!("git+{url}?tag={tag}"),
            Some(("branch", branch)) => format!("git+{url}?branch={branch}"),
            _ => format!("git+{url}#{rev}"),
        }),
    }
}

/// A `Cargo.lock` covering only what `package` depends on.
fn build_lock(
    cx: &Cx,
    package: &manifest::Package,
    sibling_checksums: &BTreeMap<String, String>,
    registry_index: &str,
) -> Result<String> {
    let globals = cx.globals;
    let workspace = manifest::load_workspace(&package.manifest_dir)?;
    let offline = globals.offline || globals.frozen;
    let lock_path = workspace.root.join(lockfile::FILE_NAME);
    let previous = super::fetch::lockfile_or_check(&lock_path, false)?;
    let index = index::open(offline)?;
    let store = store::Store::open()?;
    let git = std::sync::Arc::new(crate::fetch::GitFetcher::new(
        store,
        offline,
        cx.reporter.clone(),
    ));
    let options = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
    let resolved = resolver::resolve(&workspace, &index, previous.as_ref(), &options)?;

    let root: PackageId = resolved
        .nodes
        .keys()
        .find(|id| {
            id.name == package.name
                && matches!(id.source, SourceId::Workspace(_) | SourceId::Path(_))
        })
        .cloned()
        .with_context(|| format!("package `{}` was not found in the resolve", package.name))?;

    let root_id = root.clone();
    let mut reachable: BTreeSet<PackageId> = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !reachable.insert(id.clone()) {
            continue;
        }
        if let Some(node) = resolved.nodes.get(&id) {
            for edge in node.dependencies.values() {
                stack.push(edge.package.clone());
            }
        }
    }

    let mut name_count: BTreeMap<&str, usize> = BTreeMap::new();
    for id in &reachable {
        *name_count.entry(&id.name).or_default() += 1;
    }
    let reference = |id: &PackageId| {
        if name_count[id.name.as_str()] > 1 {
            format!("{} {}", id.name, id.version)
        } else {
            id.name.clone()
        }
    };

    let mut entries: Vec<(String, semver::Version, String)> = Vec::new();
    for id in &reachable {
        let node = &resolved.nodes[id];
        let mut text = format!(
            "[[package]]\nname = \"{}\"\nversion = \"{}\"\n",
            id.name, id.version
        );
        // Path dependencies are published crates by the time the lockfile is
        // used, so they are recorded as registry packages.
        let is_local = matches!(id.source, SourceId::Workspace(_) | SourceId::Path(_));
        if is_local && *id != root_id {
            let source = lock_source(&SourceId::Registry {
                index: registry_index.to_owned(),
            })
            .expect("registry sources always have a lock form");
            text.push_str(&format!("source = \"{source}\"\n"));
            if let Some(checksum) = sibling_checksums.get(&format!("{}-{}", id.name, id.version)) {
                text.push_str(&format!("checksum = \"{checksum}\"\n"));
            }
        } else if let Some(source) = lock_source(&id.source) {
            text.push_str(&format!("source = \"{source}\"\n"));
            if let Some(checksum) = &node.checksum {
                text.push_str(&format!("checksum = \"{checksum}\"\n"));
            }
        }
        let deps: BTreeSet<String> = node
            .dependencies
            .values()
            .map(|edge| reference(&edge.package))
            .collect();
        if !deps.is_empty() {
            text.push_str("dependencies = [\n");
            for dep in deps {
                text.push_str(&format!(" \"{dep}\",\n"));
            }
            text.push_str("]\n");
        }
        entries.push((id.name.clone(), id.version.clone(), text));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = String::from(
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n",
    );
    for (_, _, text) in entries {
        out.push('\n');
        out.push_str(&text);
    }
    Ok(out)
}

/// Unpacks a packaged crate into the overlay and returns its checksum.
fn add_to_overlay(crate_path: &Path, overlay: &Path, id: &str) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = fs::read(crate_path)
        .with_context(|| format!("failed to read `{}`", display(crate_path)))?;
    let checksum: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let destination = overlay.join(id);
    let _ = fs::remove_dir_all(&destination);
    let mut archive = tar::Archive::new(GzDecoder::new(bytes.as_slice()));
    archive.set_preserve_mtime(false);
    archive
        .unpack(overlay)
        .with_context(|| format!("failed to unpack `{}`", display(crate_path)))?;
    fs::write(
        destination.join(".cargo-checksum.json"),
        serde_json::json!({ "files": {}, "package": checksum }).to_string(),
    )?;
    Ok(checksum)
}
