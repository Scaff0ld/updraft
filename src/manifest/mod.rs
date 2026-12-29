//! Parsing of `Cargo.toml`: workspaces, members, and data models.
//!
//! Detailed parsing of packages and dependencies lives in `parse`. We read with
//! `toml_edit` so a manifest can be rewritten without reformatting the rest.

pub mod normalize;
mod parse;
pub mod targets;
pub mod validate;

pub use parse::{parse_package, read_doc};
pub use targets::{TargetDef, TargetKind, read_targets};

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use toml_edit::{Item, Table};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Default)]
pub enum DepKind {
    #[default]
    Normal,
    Build,
    Dev,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Dependency {
    pub name: String,
    pub package: Option<String>,
    pub req: Option<String>,
    pub path: Option<PathBuf>,
    pub git: Option<String>,
    pub rev: Option<String>,
    pub registry: Option<String>,
    pub optional: bool,
    pub default_features: Option<bool>,
    pub features: Vec<String>,
    pub target: Option<String>,
    pub kind: DepKind,
    #[serde(default)]
    pub artifact: Vec<String>,
    #[serde(default)]
    pub artifact_lib: bool,
    #[serde(default)]
    pub artifact_target: Option<String>,
}

impl Dependency {
    pub fn crate_name(&self) -> &str {
        self.package.as_deref().unwrap_or(&self.name)
    }

    pub fn uses_default_features(&self) -> bool {
        self.default_features.unwrap_or(true)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub rust_version: Option<String>,
    pub manifest_dir: PathBuf,
    pub dependencies: Vec<Dependency>,
    pub features: BTreeMap<String, Vec<String>>,
    pub lints: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Workspace {
    pub root: PathBuf,
    pub members: Vec<PathBuf>,
    pub packages: Vec<Package>,
    pub resolver: u8,
}

/// Loads the workspace containing `start` (a file or directory).
pub fn load_workspace(start: &Path) -> Result<Workspace> {
    let start =
        fs::canonicalize(start).with_context(|| format!("{} does not exist", start.display()))?;
    let manifest = if start.is_dir() {
        let mut dir = start.as_path();
        loop {
            let candidate = dir.join("Cargo.toml");
            if candidate.is_file() {
                break candidate;
            }
            match dir.parent() {
                Some(parent) => dir = parent,
                None => bail!(
                    "could not find `Cargo.toml` in `{}` or any parent directory",
                    start.display()
                ),
            }
        }
    } else {
        start
    };
    if !manifest.is_file() {
        bail!("no Cargo.toml in {}", manifest.display());
    }

    let root_manifest = find_workspace_manifest(&manifest)?;
    let doc = read_doc(&root_manifest)?;
    let root = root_manifest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let mut members = read_members(&doc, &root)?;
    if doc.get("package").and_then(Item::as_table).is_some() && !members.contains(&root) {
        members.push(root.clone());
    }
    members.sort();
    members.dedup();

    let inherited = doc
        .get("workspace")
        .and_then(Item::as_table)
        .and_then(|t| t.get("dependencies"))
        .and_then(Item::as_table)
        .cloned()
        .unwrap_or_default();

    let mut packages = Vec::with_capacity(members.len());
    for dir in &members {
        let path = dir.join("Cargo.toml");
        if !path.is_file() {
            bail!("workspace member without Cargo.toml: {}", dir.display());
        }
        packages.push(parse_package(&path, &inherited)?);
    }

    Ok(Workspace {
        root,
        members,
        packages,
        resolver: resolver_version(&doc)?,
    })
}

/// Reads the workspace-wide `resolver` setting. The workspace
/// table wins, then the root package, then the edition default (`2` for 2021,
/// `3` for 2024, `1` otherwise and for virtual workspaces).
fn resolver_version(doc: &toml_edit::DocumentMut) -> Result<u8> {
    let declared = doc
        .get("workspace")
        .and_then(Item::as_table)
        .and_then(|table| table.get("resolver"))
        .and_then(Item::as_str)
        .or_else(|| {
            doc.get("package")
                .and_then(Item::as_table)
                .and_then(|table| table.get("resolver"))
                .and_then(Item::as_str)
        });
    if let Some(value) = declared {
        return match value {
            "1" => Ok(1),
            "2" => Ok(2),
            "3" => Ok(3),
            other => bail!(
                "`resolver` setting `{other}` is not valid, valid options are \"1\", \"2\" or \"3\""
            ),
        };
    }
    // The root package's edition decides the default; a virtual workspace
    // stays on resolver 1. Inherited editions are read from [workspace.package].
    let edition = doc
        .get("package")
        .and_then(Item::as_table)
        .and_then(|table| table.get("edition"))
        .and_then(Item::as_str)
        .map(str::to_owned)
        .or_else(|| {
            doc.get("package")
                .and_then(Item::as_table)
                .and_then(|table| table.get("edition"))
                .and_then(|item| item.as_inline_table())
                .and_then(|table| table.get("workspace"))
                .and_then(toml_edit::Value::as_bool)
                .filter(|inherited| *inherited)
                .and_then(|_| {
                    doc.get("workspace")
                        .and_then(Item::as_table)
                        .and_then(|table| table.get("package"))
                        .and_then(Item::as_table)
                        .and_then(|table| table.get("edition"))
                        .and_then(Item::as_str)
                        .map(str::to_owned)
                })
        })
        .unwrap_or_else(|| "2015".to_owned());
    Ok(match edition.as_str() {
        "2021" => 2,
        "2024" => 3,
        _ => 1,
    })
}

/// `[workspace.package]` of the workspace containing `manifest_path`, or an
/// empty table. Members use it to inherit fields with `field.workspace = true`.
pub fn workspace_package(manifest_path: &Path) -> Table {
    let Ok(root) = find_workspace_manifest(manifest_path) else {
        return Table::new();
    };
    read_doc(&root)
        .ok()
        .and_then(|doc| {
            doc.get("workspace")
                .and_then(Item::as_table)
                .and_then(|table| table.get("package"))
                .and_then(Item::as_table)
                .cloned()
        })
        .unwrap_or_default()
}

/// Resolves a dependency's `base = "..."` into an absolute path. Without a
/// base (or for an absolute path) the value is left as-is; the caller resolves
/// it relative to the manifest directory.
pub(crate) fn resolve_path_base(
    path: PathBuf,
    base: Option<String>,
    manifest_dir: &Path,
) -> PathBuf {
    let Some(name) = base else {
        return path;
    };
    if path.is_absolute() {
        return path;
    }
    let workspace_root = find_workspace_manifest(&manifest_dir.join("Cargo.toml"))
        .map(|manifest| {
            manifest
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf()
        })
        .unwrap_or_else(|_| manifest_dir.to_path_buf());
    let config = crate::config::load(&workspace_root).unwrap_or_default();
    let base_dir = match name.as_str() {
        "workspace" => Some(workspace_root),
        other => config.path_bases.bases.get(other).map(|path| {
            if path.is_absolute() {
                path.clone()
            } else {
                workspace_root.join(path)
            }
        }),
    };
    match base_dir {
        Some(base_dir) => base_dir.join(path),
        None => path,
    }
}

/// `[workspace.lints]` of the workspace containing `manifest_path`.
pub fn workspace_lints(manifest_path: &Path) -> Option<Table> {
    let root = find_workspace_manifest(manifest_path).ok()?;
    read_doc(&root)
        .ok()?
        .get("workspace")?
        .get("lints")?
        .as_table()
        .cloned()
}

/// `[workspace.dependencies]` of the workspace containing `manifest_path`.
pub fn workspace_dependencies(manifest_path: &Path) -> Table {
    let Ok(root) = find_workspace_manifest(manifest_path) else {
        return Table::new();
    };
    read_doc(&root)
        .ok()
        .and_then(|doc| {
            doc.get("workspace")
                .and_then(Item::as_table)
                .and_then(|table| table.get("dependencies"))
                .and_then(Item::as_table)
                .cloned()
        })
        .unwrap_or_default()
}

/// Finds the workspace root for `manifest`: an explicit
/// `package.workspace = "path"` pointer wins, otherwise walks up the tree
/// until it finds a `Cargo.toml` with `[workspace]`.
fn find_workspace_manifest(manifest: &Path) -> Result<PathBuf> {
    let doc = read_doc(manifest)?;
    if let Some(pointer) = doc
        .get("package")
        .and_then(Item::as_table)
        .and_then(|table| table.get("workspace"))
        .and_then(Item::as_str)
    {
        if doc.get("workspace").and_then(Item::as_table).is_some() {
            bail!(
                "cannot configure both `package.workspace` and `[workspace]`, \
                 only one can be specified"
            );
        }
        let candidate = manifest
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(pointer)
            .join("Cargo.toml");
        if candidate.is_file() {
            let root = read_doc(&candidate)?;
            if root.get("workspace").and_then(Item::as_table).is_some() {
                return Ok(candidate);
            }
        }
    }
    let mut dir = manifest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    loop {
        let candidate = dir.join("Cargo.toml");
        if candidate.is_file() {
            let doc = read_doc(&candidate)?;
            if doc.get("workspace").and_then(Item::as_table).is_some() {
                return Ok(candidate);
            }
        }
        if !dir.pop() {
            return Ok(manifest.to_path_buf());
        }
    }
}

fn read_members(doc: &toml_edit::DocumentMut, root: &Path) -> Result<Vec<PathBuf>> {
    let Some(ws) = doc.get("workspace").and_then(Item::as_table) else {
        return Ok(Vec::new());
    };
    let Some(arr) = ws.get("members").and_then(Item::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for item in arr {
        let pattern = item
            .as_str()
            .ok_or_else(|| anyhow!("`workspace.members` must be an array of strings"))?;
        expand_member(root, pattern, &mut out)?;
    }

    if let Some(exclude) = ws.get("exclude").and_then(Item::as_array) {
        let mut excluded = Vec::new();
        for item in exclude {
            if let Some(pattern) = item.as_str() {
                expand_member(root, pattern, &mut excluded)?;
            }
        }
        out.retain(|p| !excluded.iter().any(|e| p.starts_with(e)));
    }

    Ok(out)
}

/// Reads `[package].default-run` from a `Cargo.toml`, if set.
pub fn read_default_run(manifest_path: &Path) -> Option<String> {
    let doc = read_doc(manifest_path).ok()?;
    doc.get("package")
        .and_then(Item::as_table)
        .and_then(|t| t.get("default-run"))
        .and_then(Item::as_str)
        .map(str::to_owned)
}

/// Reads `[workspace].default-members` (expanded), or falls back to all `members`.
pub fn read_workspace_default_members(ws: &Workspace) -> Vec<PathBuf> {
    let root_manifest = ws.root.join("Cargo.toml");
    let Ok(doc) = read_doc(&root_manifest) else {
        return ws.members.clone();
    };
    let Some(arr) = doc
        .get("workspace")
        .and_then(Item::as_table)
        .and_then(|t| t.get("default-members"))
        .and_then(Item::as_array)
    else {
        return ws.members.clone();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(pattern) = item.as_str() {
            let _ = expand_member(&ws.root, pattern, &mut out);
        }
    }
    if out.is_empty() {
        ws.members.clone()
    } else {
        out
    }
}

/// Reads optional Cargo package metadata fields from `Cargo.toml` for `metadata`/`read-manifest`.
pub fn read_package_extra(manifest_path: &Path) -> serde_json::Value {
    let Ok(doc) = read_doc(manifest_path) else {
        return serde_json::json!({});
    };
    let pkg = doc.get("package").and_then(Item::as_table);
    let workspace = match pkg {
        Some(table) if parse::has_inherited(table) => workspace_package(manifest_path),
        _ => Table::new(),
    };
    let field = |key: &str| pkg.and_then(|table| parse::inherited_item(table, key, &workspace));
    let str_field = |key: &str| field(key).and_then(Item::as_str).map(str::to_owned);
    let list_field = |key: &str| -> Vec<String> {
        field(key)
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let metadata = pkg
        .and_then(|t| t.get("metadata"))
        .and_then(toml_item_to_json);
    let publish = field("publish").and_then(|item| {
        if let Some(flag) = item.as_bool() {
            if flag {
                None
            } else {
                Some(Vec::<String>::new())
            }
        } else {
            item.as_array().map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
        }
    });

    serde_json::json!({
        "authors": list_field("authors"),
        "description": str_field("description"),
        "homepage": str_field("homepage"),
        "documentation": str_field("documentation"),
        "repository": str_field("repository"),
        "license": str_field("license"),
        "license_file": str_field("license-file"),
        "readme": str_field("readme"),
        "keywords": list_field("keywords"),
        "categories": list_field("categories"),
        "links": str_field("links"),
        "default_run": str_field("default-run"),
        "publish": publish,
        "metadata": metadata,
    })
}

pub fn toml_item_to_json(item: &Item) -> Option<serde_json::Value> {
    if let Some(s) = item.as_str() {
        return Some(serde_json::Value::String(s.to_owned()));
    }
    if let Some(i) = item.as_integer() {
        return Some(serde_json::json!(i));
    }
    if let Some(f) = item.as_float() {
        return Some(serde_json::json!(f));
    }
    if let Some(b) = item.as_bool() {
        return Some(serde_json::Value::Bool(b));
    }
    if let Some(arr) = item.as_array() {
        let vals = arr
            .iter()
            .filter_map(|v| toml_item_to_json(&Item::Value(v.clone())))
            .collect();
        return Some(serde_json::Value::Array(vals));
    }
    if let Some(table) = item.as_table_like() {
        let mut map = serde_json::Map::new();
        for (k, v) in table.iter() {
            if let Some(val) = toml_item_to_json(v) {
                map.insert(k.to_owned(), val);
            }
        }
        return Some(serde_json::Value::Object(map));
    }
    None
}

/// Supports `crates/*` patterns in addition to literal paths.
fn expand_member(root: &Path, pattern: &str, out: &mut Vec<PathBuf>) -> Result<()> {
    if let Some(prefix) = pattern.strip_suffix("/*") {
        let base = root.join(prefix);
        if !base.is_dir() {
            return Ok(());
        }
        for entry in fs::read_dir(&base)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                out.push(entry.path());
            }
        }
    } else {
        out.push(root.join(pattern));
    }
    Ok(())
}
