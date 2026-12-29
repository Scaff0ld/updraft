//! Parsing of an individual `Cargo.toml` and its dependency tables.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::manifest::{DepKind, Dependency, Package};

pub fn read_doc(path: &Path) -> Result<DocumentMut> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.parse::<DocumentMut>()
        .with_context(|| format!("parsing {}", path.display()))
}

/// Resolves a `[package]` field that may be inherited from
/// `[workspace.package]` (`field.workspace = true`).
pub(super) fn inherited_item<'a>(
    pkg: &'a Table,
    key: &str,
    workspace_package: &'a Table,
) -> Option<&'a Item> {
    let item = pkg.get(key)?;
    if crate::manifest::normalize::inherits(item) {
        workspace_package.get(key)
    } else {
        Some(item)
    }
}

/// Whether any entry of the table is a `{ workspace = true }` inheritance.
pub(super) fn has_inherited(table: &Table) -> bool {
    table
        .iter()
        .any(|(_, item)| crate::manifest::normalize::inherits(item))
}

pub fn parse_package(path: &Path, inherited: &Table) -> Result<Package> {
    let doc = read_doc(path)?;
    let mut warnings = Vec::new();
    super::validate::validate(
        &doc,
        &mut warnings,
        path.parent().unwrap_or_else(|| std::path::Path::new(".")),
    )?;
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    let pkg = doc
        .get("package")
        .and_then(Item::as_table)
        .ok_or_else(|| anyhow!("{} has no [package]", path.display()))?;

    // Only look for the workspace root when something is actually inherited.
    let workspace_package = if has_inherited(pkg) {
        super::workspace_package(path)
    } else {
        Table::new()
    };
    // Like Cargo: inheriting a field the workspace does not define is an
    // error, not a silent fallback to the default.
    const INHERITABLE: &[&str] = &[
        "version",
        "authors",
        "description",
        "homepage",
        "documentation",
        "readme",
        "keywords",
        "categories",
        "license",
        "license-file",
        "repository",
        "publish",
        "edition",
        "badges",
        "exclude",
        "include",
        "rust-version",
    ];
    for (key, item) in pkg {
        if crate::manifest::normalize::inherits(item)
            && INHERITABLE.contains(&key)
            && workspace_package.get(key).is_none()
        {
            bail!(
                "error inheriting `{key}` from workspace root manifest's `workspace.package.{key}`"
            );
        }
    }
    let field = |key: &str| {
        inherited_item(pkg, key, &workspace_package)
            .and_then(Item::as_str)
            .map(str::to_owned)
    };

    let name = pkg
        .get("name")
        .and_then(Item::as_str)
        .ok_or_else(|| anyhow!("{} has no package.name", path.display()))?
        .to_owned();
    let version = field("version").unwrap_or_else(|| "0.0.0".to_owned());
    let edition = field("edition").unwrap_or_else(|| "2015".to_owned());
    let rust_version = field("rust-version");

    let mut dependencies = Vec::new();
    add_from_table(
        doc.get("dependencies"),
        DepKind::Normal,
        None,
        inherited,
        path.parent().unwrap_or_else(|| Path::new(".")),
        &mut dependencies,
    )?;
    add_from_table(
        doc.get("build-dependencies"),
        DepKind::Build,
        None,
        inherited,
        path.parent().unwrap_or_else(|| Path::new(".")),
        &mut dependencies,
    )?;
    add_from_table(
        doc.get("dev-dependencies"),
        DepKind::Dev,
        None,
        inherited,
        path.parent().unwrap_or_else(|| Path::new(".")),
        &mut dependencies,
    )?;

    if let Some(target) = doc.get("target").and_then(Item::as_table) {
        for (cfg, item) in target.iter() {
            let Some(table) = item.as_table_like() else {
                continue;
            };
            add_from_table(
                table.get("dependencies"),
                DepKind::Normal,
                Some(cfg.to_owned()),
                inherited,
                path.parent().unwrap_or_else(|| Path::new(".")),
                &mut dependencies,
            )?;
            add_from_table(
                table.get("build-dependencies"),
                DepKind::Build,
                Some(cfg.to_owned()),
                inherited,
                path.parent().unwrap_or_else(|| Path::new(".")),
                &mut dependencies,
            )?;
            add_from_table(
                table.get("dev-dependencies"),
                DepKind::Dev,
                Some(cfg.to_owned()),
                inherited,
                path.parent().unwrap_or_else(|| Path::new(".")),
                &mut dependencies,
            )?;
        }
    }

    let mut features = BTreeMap::new();
    if let Some(table) = doc.get("features").and_then(Item::as_table) {
        for (name, item) in table.iter() {
            let values = item
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            features.insert(name.to_owned(), values);
        }
    }

    Ok(Package {
        name,
        version,
        edition,
        rust_version,
        manifest_dir: path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf(),
        dependencies,
        features,
        lints: lint_flags(&doc, path)?,
    })
}

/// Translates `[lints]` into rustc flags, resolving `workspace = true` against
/// `[workspace.lints]` and ordering by priority.
fn lint_flags(doc: &DocumentMut, manifest_path: &Path) -> Result<Vec<String>> {
    let Some(table) = doc.get("lints").and_then(Item::as_table) else {
        return Ok(Vec::new());
    };
    let lints = if table.get("workspace").and_then(Item::as_bool) == Some(true) {
        if table.iter().any(|(key, _)| key != "workspace") {
            bail!(
                "cannot override `workspace.lints` in `lints`, either remove the overrides \
                 or `lints.workspace = true` and manually specify the lints"
            );
        }
        super::workspace_lints(manifest_path).ok_or_else(|| {
            anyhow!("error inheriting `lints` from workspace root manifest's `workspace.lints`")
        })?
    } else {
        table.clone()
    };

    // (priority, reverse name, flag): Cargo applies the lowest priority first
    // and, within a priority, leaves the alphabetically first lint last so it
    // wins over groups like `all`.
    let mut entries: Vec<(i64, std::cmp::Reverse<String>, String)> = Vec::new();
    let mut check_cfg = Vec::new();
    for (tool, configs) in lints.iter() {
        let Some(configs) = configs.as_table_like() else {
            continue;
        };
        // `[lints.cargo]` is Cargo's own, never forwarded to rustc.
        if tool == "cargo" {
            continue;
        }
        for (name, item) in configs.iter() {
            let (level, priority, config) = match item.as_str() {
                Some(level) => (level.to_owned(), 0i64, None),
                None => {
                    let config = item.as_table_like().ok_or_else(|| {
                        anyhow!("invalid lint configuration for `lints.{tool}.{name}`")
                    })?;
                    let level = config
                        .get("level")
                        .and_then(Item::as_str)
                        .ok_or_else(|| anyhow!("`lints.{tool}.{name}.level` is required"))?
                        .to_owned();
                    let priority = config
                        .get("priority")
                        .and_then(Item::as_integer)
                        .unwrap_or(0);
                    (level, priority, Some(config))
                }
            };
            if !matches!(level.as_str(), "allow" | "warn" | "deny" | "forbid") {
                bail!("invalid lint level `{level}` for `lints.{tool}.{name}`");
            }
            let flag = if tool == "rust" {
                format!("--{level}={name}")
            } else {
                format!("--{level}={tool}::{name}")
            };
            entries.push((priority, std::cmp::Reverse(name.to_owned()), flag));
            if tool == "rust"
                && name == "unexpected_cfgs"
                && let Some(array) = config
                    .and_then(|config| config.get("check-cfg"))
                    .and_then(Item::as_array)
            {
                for value in array {
                    if let Some(value) = value.as_str() {
                        check_cfg.push(value.to_owned());
                    }
                }
            }
        }
    }
    entries.sort();
    let mut flags: Vec<String> = entries.into_iter().map(|(_, _, flag)| flag).collect();
    for cfg in check_cfg {
        flags.push("--check-cfg".to_owned());
        flags.push(cfg);
    }
    Ok(flags)
}

fn add_from_table(
    item: Option<&Item>,
    kind: DepKind,
    target: Option<String>,
    inherited: &Table,
    manifest_dir: &Path,
    out: &mut Vec<Dependency>,
) -> Result<()> {
    let Some(item) = item else { return Ok(()) };
    let Some(table) = item.as_table_like() else {
        return Ok(());
    };
    for (name, value) in table.iter() {
        out.push(parse_dep_entry(
            name,
            value,
            kind,
            target.clone(),
            inherited,
            manifest_dir,
        )?);
    }
    Ok(())
}

fn parse_dep_entry(
    name: &str,
    item: &Item,
    kind: DepKind,
    target: Option<String>,
    inherited: &Table,
    manifest_dir: &Path,
) -> Result<Dependency> {
    let (mut dep, inherits) = match item.as_str() {
        Some(req) => (
            Dependency {
                name: name.to_owned(),
                req: Some(req.to_owned()),
                ..Dependency::default()
            },
            false,
        ),
        None => {
            let table = item
                .as_table_like()
                .ok_or_else(|| anyhow!("invalid dependency: {name}"))?;
            let inherits = table
                .get("workspace")
                .and_then(Item::as_bool)
                .unwrap_or(false);
            (parse_dep_table(name, table, manifest_dir), inherits)
        }
    };
    dep.kind = kind;
    dep.target = target.clone();

    if inherits {
        let key = dep.package.as_deref().unwrap_or(&dep.name);
        let base = inherited.get(key).ok_or_else(|| {
            anyhow!("{name} uses workspace = true but is not in [workspace.dependencies]")
        })?;
        let empty = Table::new();
        let base = parse_dep_entry(key, base, kind, target, &empty, manifest_dir)?;

        if dep.req.is_none() {
            dep.req = base.req;
        }
        if dep.path.is_none() {
            dep.path = base.path;
        }
        if dep.git.is_none() {
            dep.git = base.git;
        }
        if dep.rev.is_none() {
            dep.rev = base.rev;
        }
        if dep.registry.is_none() {
            dep.registry = base.registry;
        }
        if dep.package.is_none() {
            dep.package = base.package;
        }
        if dep.default_features.is_none() {
            dep.default_features = base.default_features;
        }
        dep.optional |= base.optional;
        for feature in base.features {
            if !dep.features.contains(&feature) {
                dep.features.push(feature);
            }
        }
    }

    Ok(dep)
}

fn string_array(table: &dyn TableLike, key: &str) -> Vec<String> {
    table
        .get(key)
        .and_then(Item::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_dep_table(name: &str, table: &dyn TableLike, manifest_dir: &Path) -> Dependency {
    let get = |key: &str| table.get(key).and_then(Item::as_str).map(str::to_owned);

    let rev = get("rev")
        .or_else(|| get("tag").map(|tag| format!("tag:{tag}")))
        .or_else(|| get("branch").map(|branch| format!("branch:{branch}")));

    Dependency {
        name: name.to_owned(),
        package: get("package"),
        req: get("version"),
        path: get("path")
            .map(PathBuf::from)
            .map(|path| super::resolve_path_base(path, get("base"), manifest_dir)),
        git: get("git"),
        rev,
        registry: get("registry"),
        optional: table
            .get("optional")
            .and_then(Item::as_bool)
            .unwrap_or(false),
        default_features: table.get("default-features").and_then(Item::as_bool),
        features: table
            .get("features")
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        target: None,
        kind: DepKind::Normal,
        artifact: {
            let mut values = string_array(table, "artifact");
            if values.is_empty()
                && let Some(single) = get("artifact")
            {
                values.push(single);
            }
            values
        },
        artifact_lib: table.get("lib").and_then(Item::as_bool).unwrap_or(false),
        artifact_target: get("target"),
    }
}
