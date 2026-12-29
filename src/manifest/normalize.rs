//! Produces the `Cargo.toml` stored inside `.crate` files and vendored git
//! sources: workspace inheritance (`x.workspace = true`) is resolved and, for
//! publishing, `path`/`git` dependencies are reduced to their `version`.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value, value};

const DEP_SECTIONS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

pub struct Normalized {
    pub text: String,
    /// Files referenced by the manifest that live outside the package
    /// directory (`(absolute source, name inside the package)`).
    pub extra_files: Vec<(PathBuf, String)>,
}

/// Lexically normalizes `.` and `..` components.
pub fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `target` relative to `base` (both absolute and normalized).
pub(crate) fn relative_to(base: &Path, target: &Path) -> PathBuf {
    let base: Vec<_> = base.components().collect();
    let target: Vec<_> = target.components().collect();
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for component in &target[common..] {
        out.push(component.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct WorkspaceRoot {
    dir: PathBuf,
    doc: DocumentMut,
}

fn find_workspace_root(manifest: &Path, doc: &DocumentMut) -> Result<Option<WorkspaceRoot>> {
    let dir = manifest.parent().unwrap_or(Path::new("."));
    if doc.get("workspace").is_some() {
        return Ok(Some(WorkspaceRoot {
            dir: dir.to_path_buf(),
            doc: doc.clone(),
        }));
    }
    if let Some(explicit) = doc
        .get("package")
        .and_then(|package| package.get("workspace"))
        .and_then(Item::as_str)
    {
        let candidate = clean_path(&dir.join(explicit)).join("Cargo.toml");
        let text = std::fs::read_to_string(&candidate)
            .with_context(|| format!("failed to read workspace root `{}`", candidate.display()))?;
        return Ok(Some(WorkspaceRoot {
            dir: candidate.parent().unwrap().to_path_buf(),
            doc: text.parse()?,
        }));
    }
    for ancestor in dir.ancestors().skip(1) {
        let candidate = ancestor.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&candidate)
            && let Ok(parsed) = text.parse::<DocumentMut>()
            && parsed.get("workspace").is_some()
        {
            return Ok(Some(WorkspaceRoot {
                dir: ancestor.to_path_buf(),
                doc: parsed,
            }));
        }
    }
    Ok(None)
}

pub(crate) fn inherits(item: &Item) -> bool {
    match item {
        Item::Table(table) => table
            .get("workspace")
            .and_then(Item::as_bool)
            .unwrap_or(false),
        Item::Value(Value::InlineTable(table)) => table
            .get("workspace")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        _ => false,
    }
}

fn as_table_like(item: &Item) -> Option<&dyn toml_edit::TableLike> {
    item.as_table_like()
}

fn to_inline(item: &Item) -> Option<InlineTable> {
    match item {
        Item::Value(Value::String(s)) => {
            let mut table = InlineTable::new();
            table.insert("version", Value::from(s.value().as_str()));
            Some(table)
        }
        Item::Value(Value::InlineTable(table)) => Some(table.clone()),
        Item::Table(table) => Some(table.clone().into_inline_table()),
        _ => None,
    }
}

fn string_array(values: impl IntoIterator<Item = String>) -> Array {
    let mut array = Array::new();
    for value in values {
        array.push(value);
    }
    array
}

fn features_of(item: Option<&Value>) -> Vec<String> {
    item.and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn resolve_dep(
    name: &str,
    local: &Item,
    ws: &WorkspaceRoot,
    member_dir: &Path,
) -> Result<Option<Item>> {
    if !inherits(local) {
        return Ok(None);
    }
    let base = ws
        .doc
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.get(name))
        .with_context(|| {
            format!("`dependency.{name}` was not found in `workspace.dependencies`")
        })?;
    let mut merged = to_inline(base)
        .with_context(|| format!("`workspace.dependencies.{name}` has an unsupported shape"))?;
    let local_table = to_inline(local).unwrap_or_default();

    if let Some(Value::String(path)) = merged.get("path").cloned() {
        let absolute = clean_path(&ws.dir.join(path.value()));
        let relative = relative_to(&clean_path(member_dir), &absolute);
        merged.insert("path", Value::from(slashes(&relative)));
    }

    let mut features = features_of(merged.get("features"));
    for feature in features_of(local_table.get("features")) {
        if !features.contains(&feature) {
            features.push(feature);
        }
    }
    if !features.is_empty() {
        merged.insert("features", Value::Array(string_array(features)));
    }
    if let Some(optional) = local_table.get("optional") {
        merged.insert("optional", optional.clone());
    }
    Ok(Some(Item::Value(Value::InlineTable(merged))))
}

fn rebase_file(value: &str, ws_dir: &Path, member_dir: &Path) -> String {
    let absolute = clean_path(&ws_dir.join(value));
    slashes(&relative_to(&clean_path(member_dir), &absolute))
}

fn resolve_dep_tables(
    table: &mut Table,
    ws: &Option<WorkspaceRoot>,
    member_dir: &Path,
) -> Result<()> {
    for section in DEP_SECTIONS {
        let Some(deps) = table.get_mut(section).and_then(Item::as_table_like_mut) else {
            continue;
        };
        let names: Vec<String> = deps.iter().map(|(name, _)| name.to_owned()).collect();
        for name in names {
            let Some(local) = deps.get(&name) else {
                continue;
            };
            if !inherits(local) {
                continue;
            }
            let Some(ws) = ws else {
                bail!("failed to find a workspace root for `dependency.{name}`");
            };
            let package_name = name.clone();
            if let Some(item) = resolve_dep(&package_name, local, ws, member_dir)? {
                deps.insert(&name, item);
            }
        }
    }
    Ok(())
}

/// Resolves workspace inheritance. `publish` additionally prepares the
/// manifest for upload.
pub fn normalize(manifest_path: &Path, publish: bool) -> Result<Normalized> {
    let text = std::fs::read_to_string(manifest_path)
        .with_context(|| format!("failed to read `{}`", manifest_path.display()))?;
    let mut doc: DocumentMut = text
        .parse()
        .with_context(|| format!("failed to parse `{}`", manifest_path.display()))?;
    let member_dir = manifest_path
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let ws = find_workspace_root(manifest_path, &doc)?;
    let mut extra_files = Vec::new();

    // [package] inheritance.
    if let Some(package) = doc.get_mut("package").and_then(Item::as_table_like_mut) {
        let keys: Vec<String> = package.iter().map(|(k, _)| k.to_owned()).collect();
        for key in keys {
            let Some(item) = package.get(&key) else {
                continue;
            };
            if !inherits(item) {
                continue;
            }
            let Some(ws) = &ws else {
                bail!("failed to find a workspace root to inherit `package.{key}`");
            };
            let inherited = ws
                .doc
                .get("workspace")
                .and_then(|w| w.get("package"))
                .and_then(|p| p.get(&key))
                .with_context(|| format!("`workspace.package.{key}` was not defined"))?
                .clone();
            let inherited = match (key.as_str(), inherited.as_str()) {
                ("readme" | "license-file", Some(path)) => {
                    Item::Value(Value::from(rebase_file(path, &ws.dir, &member_dir)))
                }
                _ => inherited,
            };
            package.insert(&key, inherited);
        }
    }

    // Dependencies, including `[target.*]` tables.
    resolve_dep_tables(doc.as_table_mut(), &ws, &member_dir)?;
    if let Some(targets) = doc.get_mut("target").and_then(Item::as_table_like_mut) {
        let names: Vec<String> = targets.iter().map(|(k, _)| k.to_owned()).collect();
        for name in names {
            if let Some(table) = targets.get_mut(&name).and_then(Item::as_table_mut) {
                resolve_dep_tables(table, &ws, &member_dir)?;
            }
        }
    }

    // [lints] workspace = true
    if doc.get("lints").map(inherits).unwrap_or(false) {
        let inherited = ws
            .as_ref()
            .and_then(|ws| ws.doc.get("workspace"))
            .and_then(|w| w.get("lints"))
            .cloned();
        match inherited {
            Some(lints) => {
                doc.insert("lints", lints);
            }
            None => {
                doc.remove("lints");
            }
        }
    }

    // `[package]` fields that must not stay as inherited tables in the output.
    if publish {
        prepare_for_publish(&mut doc, &member_dir, &mut extra_files)?;
    }

    Ok(Normalized {
        text: doc.to_string(),
        extra_files,
    })
}

fn has(table: &dyn toml_edit::TableLike, key: &str) -> bool {
    table.get(key).is_some()
}

fn prepare_for_publish(
    doc: &mut DocumentMut,
    member_dir: &Path,
    extra_files: &mut Vec<(PathBuf, String)>,
) -> Result<()> {
    expand_targets(doc, member_dir)?;
    doc.remove("workspace");
    doc.remove("patch");
    doc.remove("replace");
    if let Some(package) = doc.get_mut("package").and_then(Item::as_table_like_mut) {
        package.remove("workspace");
        for key in ["readme", "license-file"] {
            let Some(path) = package.get(key).and_then(Item::as_str).map(str::to_owned) else {
                continue;
            };
            let absolute = clean_path(&member_dir.join(&path));
            if absolute.strip_prefix(clean_path(member_dir)).is_err() {
                // Points outside of the package: it is copied into the root.
                let name = absolute
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                extra_files.push((absolute, name.clone()));
                package.insert(key, Item::Value(Value::from(name)));
            } else {
                package.insert(key, Item::Value(Value::from(path.replace('\\', "/"))));
            }
        }
    }

    let mut removed_dev: Vec<String> = Vec::new();
    process_dependency_tables(doc.as_table_mut(), &mut removed_dev)?;
    if let Some(targets) = doc.get_mut("target").and_then(Item::as_table_like_mut) {
        let names: Vec<String> = targets.iter().map(|(k, _)| k.to_owned()).collect();
        for name in names {
            if let Some(table) = targets.get_mut(&name).and_then(Item::as_table_mut) {
                process_dependency_tables(table, &mut removed_dev)?;
            }
        }
    }

    // Features that enable a dev-dependency that was dropped.
    if !removed_dev.is_empty()
        && let Some(features) = doc.get_mut("features").and_then(Item::as_table_like_mut)
    {
        let names: Vec<String> = features.iter().map(|(k, _)| k.to_owned()).collect();
        for name in names {
            let Some(array) = features.get_mut(&name).and_then(Item::as_array_mut) else {
                continue;
            };
            array.retain(|value| {
                let Some(entry) = value.as_str() else {
                    return true;
                };
                let dep = entry
                    .strip_prefix("dep:")
                    .unwrap_or(entry)
                    .split(['/', '?'])
                    .next()
                    .unwrap_or(entry);
                let is_dep_ref = entry.starts_with("dep:") || entry.contains('/');
                !(is_dep_ref && removed_dev.iter().any(|d| d == dep))
            });
        }
    }
    Ok(())
}

fn process_dependency_tables(table: &mut Table, removed_dev: &mut Vec<String>) -> Result<()> {
    for section in DEP_SECTIONS {
        let is_dev = section == "dev-dependencies";
        let Some(deps) = table.get_mut(section).and_then(Item::as_table_like_mut) else {
            continue;
        };
        let names: Vec<String> = deps.iter().map(|(k, _)| k.to_owned()).collect();
        for name in names {
            let Some(item) = deps.get_mut(&name) else {
                continue;
            };
            let Some(spec) = item.as_table_like_mut() else {
                continue;
            };
            let is_path = has(spec, "path");
            let is_git = has(spec, "git");
            if !is_path && !is_git {
                continue;
            }
            let has_version = has(spec, "version");
            if !has_version {
                if is_dev {
                    removed_dev.push(name.clone());
                    deps.remove(&name);
                    continue;
                }
                if is_git && !is_path {
                    bail!(
                        "all dependencies must have a version requirement specified when publishing.\ndependency `{name}` does not specify a version"
                    );
                }
                bail!(
                    "all dependencies must have a version specified when publishing.\ndependency `{name}` does not specify a version\nNote: The published dependency will use the version from crates.io,\nthe `path` specification will be removed from the dependency declaration."
                );
            }
            for key in ["path", "git", "branch", "tag", "rev"] {
                spec.remove(key);
            }
        }
    }
    Ok(())
}

/// Targets found by following the standard layout: `(name, path)`.
pub(crate) fn discover(
    dir: &Path,
    default_dir: &str,
    package_name: &str,
    is_bin: bool,
) -> Vec<(String, String)> {
    let mut found = Vec::new();
    if is_bin && dir.join("src/main.rs").is_file() {
        found.push((package_name.to_owned(), "src/main.rs".to_owned()));
    }
    let Ok(entries) = std::fs::read_dir(dir.join(default_dir)) else {
        return found;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if path.is_file() {
            if let Some(stem) = file_name.strip_suffix(".rs") {
                found.push((stem.to_owned(), format!("{default_dir}/{file_name}")));
            }
        } else if path.join("main.rs").is_file() {
            found.push((
                file_name.clone(),
                format!("{default_dir}/{file_name}/main.rs"),
            ));
        }
    }
    found
}

/// Path of an explicit target that did not spell it out.
pub(crate) fn infer_path(
    dir: &Path,
    default_dir: &str,
    name: &str,
    package_name: &str,
    is_bin: bool,
) -> String {
    if is_bin && name == package_name && dir.join("src/main.rs").is_file() {
        return "src/main.rs".to_owned();
    }
    let flat = format!("{default_dir}/{name}.rs");
    if dir.join(&flat).is_file() {
        return flat;
    }
    let nested = format!("{default_dir}/{name}/main.rs");
    if dir.join(&nested).is_file() {
        return nested;
    }
    flat
}

/// Writes the discovered targets explicitly (`[lib]`, `[[bin]]`, ...) and turns
/// the `auto*` switches off, as cargo does in the manifest it packages.
fn expand_targets(doc: &mut DocumentMut, dir: &Path) -> Result<()> {
    let Some(package_name) = doc
        .get("package")
        .and_then(|package| package.get("name"))
        .and_then(Item::as_str)
        .map(str::to_owned)
    else {
        return Ok(());
    };
    let auto = |doc: &DocumentMut, key: &str| {
        doc.get("package")
            .and_then(|package| package.get(key))
            .and_then(Item::as_bool)
            .unwrap_or(true)
    };

    let lib_exists = doc.get("lib").is_some();
    if lib_exists || (auto(doc, "autolib") && dir.join("src/lib.rs").is_file()) {
        if !lib_exists {
            doc.insert("lib", Item::Table(Table::new()));
        }
        if let Some(lib) = doc.get_mut("lib").and_then(Item::as_table_like_mut) {
            if lib.get("name").is_none() {
                lib.insert("name", value(package_name.replace('-', "_")));
            }
            if lib.get("path").is_none() {
                lib.insert("path", value("src/lib.rs"));
            }
        }
    }

    for (section, default_dir, auto_key) in [
        ("bin", "src/bin", "autobins"),
        ("example", "examples", "autoexamples"),
        ("test", "tests", "autotests"),
        ("bench", "benches", "autobenches"),
    ] {
        let is_bin = section == "bin";
        let discovering = auto(doc, auto_key);
        let mut targets = match doc.remove(section) {
            Some(Item::ArrayOfTables(array)) => array,
            Some(other) => {
                // Inline arrays are left as written.
                doc.insert(section, other);
                continue;
            }
            None => ArrayOfTables::new(),
        };
        let mut names: Vec<String> = Vec::new();
        let mut paths: Vec<String> = Vec::new();
        for table in targets.iter_mut() {
            let name = table
                .get("name")
                .and_then(Item::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| package_name.clone());
            if table.get("name").is_none() {
                table.insert("name", value(name.clone()));
            }
            let path = match table.get("path").and_then(Item::as_str) {
                Some(path) => path.to_owned(),
                None => {
                    let path = infer_path(dir, default_dir, &name, &package_name, is_bin);
                    table.insert("path", value(path.clone()));
                    path
                }
            };
            names.push(name);
            paths.push(path);
        }
        if discovering {
            for (name, path) in discover(dir, default_dir, &package_name, is_bin) {
                if names.contains(&name) || paths.contains(&path) {
                    continue;
                }
                let mut table = Table::new();
                table.insert("name", value(name.clone()));
                table.insert("path", value(path.clone()));
                targets.push(table);
                names.push(name);
                paths.push(path);
            }
        }
        if !targets.is_empty() {
            doc.insert(section, Item::ArrayOfTables(targets));
        }
    }

    if let Some(package) = doc.get_mut("package").and_then(Item::as_table_like_mut) {
        for key in [
            "autolib",
            "autobins",
            "autoexamples",
            "autotests",
            "autobenches",
        ] {
            package.insert(key, value(false));
        }
    }
    Ok(())
}
