//! Cargo-compatible implementations for dual-mode subcommands:
//! `config get`, `metadata`, `locate-project`, `verify-project`, `read-manifest`,
//! `add`, `remove`, `tree`, `info`, `pkgid`, `search`, and `install` tracking.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};
use semver::Version;
use serde_json::{Value, json};
use toml_edit::{DocumentMut, InlineTable, Item, Table};

use crate::{
    config,
    index::{IndexProvider, SparseIndex},
    lockfile::{self, LockedPackage, Lockfile},
    manifest, platform, registry as registry_mod,
    report::Reporter,
    resolver,
};

fn display(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

fn manifest_start(path: Option<PathBuf>, manifest_path: Option<PathBuf>) -> PathBuf {
    manifest_path.or(path).unwrap_or_else(|| PathBuf::from("."))
}

pub fn run_config_get(
    key: Option<&str>,
    format: &str,
    show_origin: bool,
    merged: bool,
    start: &Path,
) -> Result<()> {
    if !merged {
        let layers = config::load_layer_documents(start)?;
        if format == "json" {
            let mut entries = serde_json::Map::new();
            for (origin, doc) in layers {
                let item = match key {
                    Some(k) => config::get_item(&doc, k).cloned(),
                    None => Some(doc.as_item().clone()),
                };
                if let Some(item) = item
                    && let Some(val) = manifest::toml_item_to_json(&item)
                {
                    entries.insert(origin, val);
                }
            }
            println!("{}", serde_json::to_string_pretty(&Value::Object(entries))?);
        } else {
            for (origin, doc) in layers {
                let item = match key {
                    Some(k) => config::get_item(&doc, k).cloned(),
                    None => Some(doc.as_item().clone()),
                };
                if let Some(item) = item {
                    let rendered = render_toml_kv(key, &item);
                    if !rendered.trim().is_empty() {
                        if show_origin {
                            println!("# {origin}");
                        }
                        print!("{rendered}");
                    }
                }
            }
        }
        return Ok(());
    }

    let doc = config::load_merged_document(start)?;
    let selected = match key {
        Some(k) => config::get_item(&doc, k)
            .cloned()
            .ok_or_else(|| anyhow!("config value `{k}` is not set"))?,
        None => doc.as_item().clone(),
    };

    if format == "json" {
        let json_val = manifest::toml_item_to_json(&selected).unwrap_or(Value::Null);
        println!("{}", serde_json::to_string_pretty(&json_val)?);
    } else {
        let origin_comment = if show_origin {
            find_origin(start, key)
                .map(|o| format!(" # {o}"))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let rendered = render_toml_kv(key, &selected);
        if origin_comment.is_empty() {
            print!("{rendered}");
        } else {
            for line in rendered.lines() {
                println!("{line}{origin_comment}");
            }
        }
    }
    Ok(())
}

fn find_origin(start: &Path, key: Option<&str>) -> Option<String> {
    let key = key?;
    let layers = config::load_layer_documents(start).ok()?;
    for (origin, doc) in layers.into_iter().rev() {
        if config::get_item(&doc, key).is_some() {
            return Some(origin);
        }
    }
    None
}

fn render_toml_kv(key: Option<&str>, item: &Item) -> String {
    match (key, item) {
        (Some(k), Item::Value(val)) => format!("{k} = {val}\n"),
        (Some(k), Item::Table(tbl)) => {
            let mut out = String::new();
            for (child, val) in tbl.iter() {
                let full = format!("{k}.{child}");
                out.push_str(&render_toml_kv(Some(&full), val));
            }
            out
        }
        (None, Item::Table(tbl)) => {
            let mut doc = DocumentMut::new();
            *doc.as_table_mut() = tbl.clone();
            doc.to_string()
        }
        _ => format!("{item}\n"),
    }
}

pub fn run_locate_project(
    path: Option<PathBuf>,
    manifest_path: Option<PathBuf>,
    workspace_flag: bool,
    message_format: Option<&str>,
) -> Result<()> {
    let start = manifest_start(path, manifest_path);
    let canon = fs::canonicalize(&start).unwrap_or(start);
    let local_manifest = if canon.is_dir() {
        canon.join("Cargo.toml")
    } else {
        canon
    };
    if !local_manifest.is_file() {
        bail!(
            "could not find `Cargo.toml` in `{}`",
            display(&local_manifest)
        );
    }

    let root_path = if workspace_flag {
        let ws = manifest::load_workspace(&local_manifest)?;
        ws.root.join("Cargo.toml")
    } else {
        local_manifest
    };
    let root_str = display(&root_path);
    match message_format.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("plain") => println!("{root_str}"),
        _ => println!("{}", serde_json::to_string(&json!({ "root": root_str }))?),
    }
    Ok(())
}

pub fn run_verify_project(path: Option<PathBuf>, manifest_path: Option<PathBuf>) -> Result<()> {
    let start = manifest_start(path, manifest_path);
    match manifest::load_workspace(&start) {
        Ok(_) => {
            println!("{}", json!({ "success": "true" }));
            Ok(())
        }
        Err(err) => {
            println!("{}", json!({ "invalid": format!("{err:#}") }));
            std::process::exit(1);
        }
    }
}

pub fn run_read_manifest(path: Option<PathBuf>, manifest_path: Option<PathBuf>) -> Result<()> {
    let start = manifest_start(path, manifest_path);
    let ws = manifest::load_workspace(&start)?;
    let canon = fs::canonicalize(&start).unwrap_or(start);
    let target_dir = if canon.is_dir() {
        canon
    } else {
        canon.parent().unwrap_or(&ws.root).to_path_buf()
    };
    let pkg = ws
        .packages
        .iter()
        .find(|p| p.manifest_dir == target_dir)
        .or_else(|| ws.packages.first())
        .ok_or_else(|| anyhow!("no package in manifest"))?;
    let serialized = serialize_package(pkg, None);
    println!("{}", serde_json::to_string(&serialized)?);
    Ok(())
}

pub struct MetadataArgs<'a> {
    pub path: Option<PathBuf>,
    pub manifest_path: Option<PathBuf>,
    pub no_deps: bool,
    pub format_version: u32,
    pub filter_platforms: &'a [String],
    pub features: &'a [String],
    pub all_features: bool,
    pub no_default_features: bool,
    pub offline: bool,
    pub locked: bool,
    pub reporter: &'a Reporter,
}

pub fn run_metadata(args: MetadataArgs<'_>) -> Result<()> {
    let MetadataArgs {
        path,
        manifest_path,
        no_deps,
        format_version,
        filter_platforms,
        features,
        all_features,
        no_default_features,
        offline,
        locked,
        reporter,
    } = args;
    if format_version != 1 {
        bail!("metadata version {format_version} not supported, only 1 is currently supported");
    }
    let start = manifest_start(path, manifest_path);
    let ws = manifest::load_workspace(&start)?;
    let loaded = config::load(&ws.root).unwrap_or_default();
    let target_dir = loaded
        .build
        .target_dir
        .clone()
        .unwrap_or_else(|| ws.root.join("target"));
    let build_dir = target_dir.join("updraft");

    let ws_members: Vec<String> = ws
        .packages
        .iter()
        .map(|p| cargo_pkg_id(&p.name, &p.version, None, Some(&p.manifest_dir)))
        .collect();
    let default_dirs = manifest::read_workspace_default_members(&ws);
    let ws_default_members: Vec<String> = ws
        .packages
        .iter()
        .filter(|p| default_dirs.contains(&p.manifest_dir))
        .map(|p| cargo_pkg_id(&p.name, &p.version, None, Some(&p.manifest_dir)))
        .collect();

    let ws_metadata = manifest::read_doc(&ws.root.join("Cargo.toml"))
        .ok()
        .and_then(|d| {
            d.get("workspace")
                .and_then(Item::as_table)
                .and_then(|w| w.get("metadata"))
                .and_then(manifest::toml_item_to_json)
        });

    if no_deps {
        let packages: Vec<Value> = ws
            .packages
            .iter()
            .map(|p| serialize_package(p, None))
            .collect();
        println!(
            "{}",
            serde_json::to_string(&json!({
                "packages": packages,
                "workspace_members": ws_members,
                "workspace_default_members": ws_default_members,
                "resolve": Value::Null,
                "target_directory": display(&target_dir),
                "build_directory": display(&build_dir),
                "version": 1,
                "workspace_root": display(&ws.root),
                "metadata": ws_metadata,
            }))?
        );
        return Ok(());
    }

    let lock_path = loaded
        .resolver
        .lockfile_path
        .clone()
        .map(|p| if p.is_absolute() { p } else { ws.root.join(p) })
        .unwrap_or_else(|| ws.root.join(lockfile::FILE_NAME));
    let previous = Lockfile::load(&lock_path)?;
    if locked && previous.is_none() {
        bail!("the lockfile does not exist and --locked was passed");
    }

    let plat = match filter_platforms.first() {
        Some(triple) => platform::Platform::for_target(triple)?,
        None => platform::Platform::host()?,
    };
    let index = SparseIndex::open(offline)?;
    let store = crate::store::Store::open()?;
    let git = std::sync::Arc::new(crate::fetch::GitFetcher::new(
        store,
        offline,
        reporter.clone(),
    ));
    let mut opts = resolver::ResolveOptions::new(plat).with_git(git);
    opts.forced_features = features.iter().cloned().collect();
    opts.all_features = all_features;
    opts.no_default_features = no_default_features;
    opts.incompatible_rust_versions = loaded.resolver.incompatible_rust_versions.clone();
    let resolved = resolver::resolve(&ws, &index, previous.as_ref(), &opts)?;

    let mut packages = Vec::new();
    let mut resolve_nodes = Vec::new();
    for node in resolved.nodes.values() {
        let pkg_id_str = cargo_pkg_id_from_resolved(&node.id);
        let manifest_dir = match &node.id.source {
            resolver::SourceId::Workspace(p) | resolver::SourceId::Path(p) => Some(p.clone()),
            resolver::SourceId::Registry { .. } => {
                let s = crate::store::Store::open().ok();
                s.map(|st| st.src_dir(&node.id.name, &node.id.version.to_string()))
                    .filter(|d| d.join("Cargo.toml").is_file())
            }
            resolver::SourceId::Git { .. } => None,
        };
        if let Some(ws_pkg) = ws.packages.iter().find(|p| p.name == node.id.name) {
            packages.push(serialize_package(ws_pkg, Some(&pkg_id_str)));
        } else if let Some(dir) = &manifest_dir {
            if let Ok(parsed) = manifest::parse_package(&dir.join("Cargo.toml"), &Table::new()) {
                packages.push(serialize_package(&parsed, Some(&pkg_id_str)));
            } else {
                packages.push(minimal_serialized_package(&node.id, &pkg_id_str));
            }
        } else {
            packages.push(minimal_serialized_package(&node.id, &pkg_id_str));
        }

        let mut dep_ids = Vec::new();
        let mut deps_detail = Vec::new();
        for (alias, edge) in &node.dependencies {
            let dep_pkg_id = cargo_pkg_id_from_resolved(&edge.package);
            dep_ids.push(dep_pkg_id.clone());
            let kind_val = if edge.kind == "normal" {
                Value::Null
            } else {
                Value::String(edge.kind.clone())
            };
            deps_detail.push(json!({
                "name": alias.replace('-', "_"),
                "pkg": dep_pkg_id,
                "dep_kinds": [{
                    "kind": kind_val,
                    "target": edge.target,
                }],
            }));
        }
        resolve_nodes.push(json!({
            "id": pkg_id_str,
            "dependencies": dep_ids,
            "deps": deps_detail,
            "features": node.features.iter().collect::<Vec<_>>(),
        }));
    }

    let root_id = cargo_pkg_id_from_resolved(&resolved.root);
    println!(
        "{}",
        serde_json::to_string(&json!({
            "packages": packages,
            "workspace_members": ws_members,
            "workspace_default_members": ws_default_members,
            "resolve": {
                "nodes": resolve_nodes,
                "root": root_id,
            },
            "target_directory": display(&target_dir),
            "build_directory": display(&build_dir),
            "version": 1,
            "workspace_root": display(&ws.root),
            "metadata": ws_metadata,
        }))?
    );
    Ok(())
}

fn path_url(dir: &Path) -> String {
    let raw = display(dir).replace('\\', "/");
    if raw.starts_with('/') {
        format!("path+file://{raw}")
    } else {
        format!("path+file:///{raw}")
    }
}

fn cargo_pkg_id(name: &str, version: &str, source: Option<&str>, dir: Option<&Path>) -> String {
    match (source, dir) {
        (Some(src), _) => format!("{src}#{name}@{version}"),
        (None, Some(d)) => format!("{}#{name}@{version}", path_url(d)),
        (None, None) => format!("{name}@{version}"),
    }
}

pub(crate) fn cargo_pkg_id_from_resolved(id: &resolver::PackageId) -> String {
    match &id.source {
        resolver::SourceId::Workspace(p) | resolver::SourceId::Path(p) => {
            cargo_pkg_id(&id.name, &id.version.to_string(), None, Some(p))
        }
        resolver::SourceId::Registry { index } => {
            let src = if index == resolver::DEFAULT_INDEX {
                "registry+https://github.com/rust-lang/crates.io-index".to_owned()
            } else {
                format!("registry+{index}")
            };
            format!("{src}#{}@{}", id.name, id.version)
        }
        resolver::SourceId::Git { url, rev } => {
            format!("git+{url}?rev={rev}#{}@{}", id.name, id.version)
        }
    }
}

fn serialize_package(pkg: &manifest::Package, id_override: Option<&str>) -> Value {
    let manifest_path = pkg.manifest_dir.join("Cargo.toml");
    let extra = manifest::read_package_extra(&manifest_path);
    let targets_raw = manifest::read_targets(&manifest_path).unwrap_or_default();
    let targets: Vec<Value> = targets_raw
        .into_iter()
        .map(|t| {
            let kind = match t.kind {
                manifest::TargetKind::Lib if t.proc_macro => vec!["proc-macro"],
                manifest::TargetKind::Lib => vec!["lib"],
                manifest::TargetKind::Bin => vec!["bin"],
                manifest::TargetKind::BuildScript => vec!["custom-build"],
                manifest::TargetKind::Example => vec!["example"],
                manifest::TargetKind::Test => vec!["test"],
                manifest::TargetKind::Bench => vec!["bench"],
            };
            let crate_types: Vec<String> =
                if t.kind == manifest::TargetKind::Lib && !t.crate_types.is_empty() {
                    t.crate_types.clone()
                } else if t.kind == manifest::TargetKind::Lib && !t.proc_macro {
                    vec!["lib".into()]
                } else if t.proc_macro {
                    vec!["proc-macro".into()]
                } else {
                    vec!["bin".into()]
                };
            json!({
                "kind": kind,
                "crate_types": crate_types,
                "name": t.name,
                "src_path": display(&pkg.manifest_dir.join(&t.path)),
                "edition": t.edition.as_deref().unwrap_or(&pkg.edition),
                "doc": t.doc,
                "doctest": t.kind == manifest::TargetKind::Lib && !t.proc_macro && t.doctest,
                "test": t.test,
            })
        })
        .collect();
    let deps: Vec<Value> = pkg
        .dependencies
        .iter()
        .map(|d| {
            let kind = match d.kind {
                manifest::DepKind::Normal => Value::Null,
                manifest::DepKind::Build => Value::String("build".into()),
                manifest::DepKind::Dev => Value::String("dev".into()),
            };
            let dep_kind = match d.kind {
                manifest::DepKind::Normal => "normal",
                manifest::DepKind::Build => "build",
                manifest::DepKind::Dev => "dev",
            };
            json!({
                "name": d.crate_name(),
                "source": Value::Null,
                "req": d.req.clone().unwrap_or_else(|| "*".into()),
                "kind": kind,
                "dep_kinds": [{
                    "kind": if d.kind == manifest::DepKind::Normal { Value::Null } else { Value::String(dep_kind.into()) },
                    "target": d.target,
                }],
                "rename": if d.package.is_some() { Some(d.name.clone()) } else { None },
                "optional": d.optional,
                "uses_default_features": d.uses_default_features(),
                "features": d.features,
                "target": d.target,
                "registry": d.registry,
                "path": d.path.as_ref().map(|p| display(&pkg.manifest_dir.join(p))),
            })
        })
        .collect();

    let id = id_override
        .map(str::to_owned)
        .unwrap_or_else(|| cargo_pkg_id(&pkg.name, &pkg.version, None, Some(&pkg.manifest_dir)));

    json!({
        "name": pkg.name,
        "version": pkg.version,
        "id": id,
        "license": extra.get("license").cloned().unwrap_or(Value::Null),
        "license_file": extra.get("license_file").cloned().unwrap_or(Value::Null),
        "description": extra.get("description").cloned().unwrap_or(Value::Null),
        "source": Value::Null,
        "dependencies": deps,
        "targets": targets,
        "features": pkg.features,
        "manifest_path": display(&manifest_path),
        "metadata": extra.get("metadata").cloned().unwrap_or(Value::Null),
        "publish": extra.get("publish").cloned().unwrap_or(Value::Null),
        "authors": extra.get("authors").cloned().unwrap_or_else(|| json!([])),
        "categories": extra.get("categories").cloned().unwrap_or_else(|| json!([])),
        "keywords": extra.get("keywords").cloned().unwrap_or_else(|| json!([])),
        "readme": extra.get("readme").cloned().unwrap_or(Value::Null),
        "repository": extra.get("repository").cloned().unwrap_or(Value::Null),
        "homepage": extra.get("homepage").cloned().unwrap_or(Value::Null),
        "documentation": extra.get("documentation").cloned().unwrap_or(Value::Null),
        "edition": pkg.edition,
        "links": extra.get("links").cloned().unwrap_or(Value::Null),
        "default_run": extra.get("default_run").cloned().unwrap_or(Value::Null),
        "rust_version": pkg.rust_version,
    })
}

fn minimal_serialized_package(id: &resolver::PackageId, pkg_id_str: &str) -> Value {
    json!({
        "name": id.name,
        "version": id.version.to_string(),
        "id": pkg_id_str,
        "source": id.source.to_string(),
        "dependencies": [],
        "targets": [],
        "features": {},
        "manifest_path": "",
    })
}

#[allow(clippy::too_many_arguments)]
pub fn run_add(
    crates: Vec<String>,
    dev: bool,
    build: bool,
    version: Option<String>,
    features: Vec<String>,
    no_default_features: bool,
    default_features: bool,
    optional: bool,
    no_optional: bool,
    public: bool,
    no_public: bool,
    rename: Option<String>,
    path: Option<PathBuf>,
    base: Option<String>,
    git: Option<String>,
    branch: Option<String>,
    tag: Option<String>,
    rev: Option<String>,
    registry: Option<String>,
    target: Option<String>,
    package: Option<String>,
    manifest_path: Option<PathBuf>,
    dry_run: bool,
    ignore_rust_version: bool,
    offline: bool,
    reporter: &Reporter,
) -> Result<()> {
    let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
    let ws = manifest::load_workspace(&start)?;
    let target_pkg = select_single_package(&ws, package.as_deref())?;
    let manifest_file = target_pkg.manifest_dir.join("Cargo.toml");
    let mut doc = manifest::read_doc(&manifest_file)?;
    let msrv: Option<semver::Version> = if ignore_rust_version {
        None
    } else {
        doc.get("package")
            .and_then(|p| p.get("rust-version"))
            .and_then(|v| v.as_str())
            .and_then(parse_loose_version)
            .or_else(|| platform::Platform::host().ok().map(|p| p.rust_version))
    };

    let section_name = if dev {
        "dev-dependencies"
    } else if build {
        "build-dependencies"
    } else {
        "dependencies"
    };

    if base.is_some() && path.is_none() {
        bail!("`--base` requires `--path`");
    }
    // Paths are written relative to `--base` (workspace or a `[path-bases]`
    // name); without `--base`, relative to the manifest being edited.
    let path_as_written = match &path {
        Some(given) => {
            let absolute = if given.is_absolute() {
                given.clone()
            } else {
                std::env::current_dir()?.join(given)
            };
            let absolute = fs::canonicalize(&absolute).unwrap_or(absolute);
            let base_dir = match base.as_deref() {
                None => target_pkg.manifest_dir.clone(),
                Some("workspace") => ws.root.clone(),
                Some(name) => {
                    let loaded = config::load(&ws.root).unwrap_or_default();
                    let configured = loaded.path_bases.bases.get(name).ok_or_else(|| {
                        anyhow!(
                            "path base `{name}` is undefined. You must add an entry for \
                             `{name}` in the configuration `[path-bases]` table."
                        )
                    })?;
                    if configured.is_absolute() {
                        configured.clone()
                    } else {
                        ws.root.join(configured)
                    }
                }
            };
            let base_dir = fs::canonicalize(&base_dir).unwrap_or(base_dir);
            Some(
                crate::manifest::normalize::relative_to(&base_dir, &absolute)
                    .to_string_lossy()
                    .replace('\\', "/"),
            )
        }
        None => None,
    };

    let deps_list = if crates.is_empty() {
        if let Some(p) = &path {
            let local_pkg = manifest::parse_package(&p.join("Cargo.toml"), &Table::new())?;
            vec![local_pkg.name]
        } else {
            bail!("no dependencies specified (pass `CRATE[@VER]` or `--path <PATH>`)");
        }
    } else {
        crates
    };

    if rename.is_some() && deps_list.len() > 1 {
        bail!("cannot use `--rename` with multiple crates");
    }

    let index = SparseIndex::open(offline).ok();

    for spec in deps_list {
        let (crate_name, inline_ver) = match spec.split_once('@') {
            Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
            None => (spec, None),
        };
        let key_name = rename.clone().unwrap_or_else(|| crate_name.clone());
        let resolved_req = if inline_ver.is_some() {
            inline_ver
        } else if version.is_some() {
            version.clone()
        } else if path.is_none() && git.is_none() {
            lookup_latest_version(index.as_ref(), &crate_name, msrv.as_ref())
        } else {
            None
        };

        let table = ensure_dep_table(&mut doc, target.as_deref(), section_name)?;
        let needs_table = !features.is_empty()
            || no_default_features
            || default_features
            || optional
            || no_optional
            || public
            || no_public
            || rename.is_some()
            || path.is_some()
            || git.is_some()
            || registry.is_some();

        if needs_table {
            let mut inline = InlineTable::new();
            if rename.is_some() {
                inline.insert("package", toml_edit::Value::from(crate_name.as_str()));
            }
            if let Some(req) = &resolved_req {
                inline.insert("version", toml_edit::Value::from(req.as_str()));
            }
            if let Some(p) = &path_as_written {
                inline.insert("path", toml_edit::Value::from(p.as_str()));
            }
            if let Some(b) = &base {
                inline.insert("base", toml_edit::Value::from(b.as_str()));
            }
            if let Some(g) = &git {
                inline.insert("git", toml_edit::Value::from(g.as_str()));
            }
            if let Some(b) = &branch {
                inline.insert("branch", toml_edit::Value::from(b.as_str()));
            }
            if let Some(t) = &tag {
                inline.insert("tag", toml_edit::Value::from(t.as_str()));
            }
            if let Some(r) = &rev {
                inline.insert("rev", toml_edit::Value::from(r.as_str()));
            }
            if let Some(reg) = &registry {
                inline.insert("registry", toml_edit::Value::from(reg.as_str()));
            }
            if no_default_features {
                inline.insert("default-features", toml_edit::Value::from(false));
            } else if default_features {
                inline.insert("default-features", toml_edit::Value::from(true));
            }
            if optional {
                inline.insert("optional", toml_edit::Value::from(true));
            } else if no_optional {
                inline.insert("optional", toml_edit::Value::from(false));
            }
            if public {
                inline.insert("public", toml_edit::Value::from(true));
            } else if no_public {
                inline.insert("public", toml_edit::Value::from(false));
            }
            if !features.is_empty() {
                let mut arr = toml_edit::Array::new();
                for f in &features {
                    arr.push(f.as_str());
                }
                inline.insert("features", toml_edit::Value::Array(arr));
            }
            table[&key_name] = Item::Value(toml_edit::Value::InlineTable(inline));
        } else {
            let req = resolved_req.unwrap_or_else(|| "*".into());
            table[&key_name] = toml_edit::value(req);
        }

        if dry_run {
            reporter.info(&format!(
                "would add `{key_name}` to {}",
                display(&manifest_file)
            ));
        } else {
            reporter.info(&format!(
                "added `{key_name}` to {}",
                display(&manifest_file)
            ));
        }
    }

    if !dry_run {
        fs::write(&manifest_file, doc.to_string())
            .with_context(|| format!("writing {}", manifest_file.display()))?;
    }
    Ok(())
}

/// Accepts `1.70` / `1.70.0` style versions.
fn parse_loose_version(text: &str) -> Option<semver::Version> {
    crate::platform::parse_loose_version(text)
}

fn lookup_latest_version(
    index: Option<&SparseIndex>,
    crate_name: &str,
    msrv: Option<&semver::Version>,
) -> Option<String> {
    let idx = index?;
    let entries = idx.versions(crate_name).ok()?;
    let compatible =
        |entry: &&crate::index::IndexVersion| match (msrv, entry.rust_version.as_deref()) {
            (Some(have), Some(need)) => parse_loose_version(need)
                .map(|n| n <= *have)
                .unwrap_or(true),
            _ => true,
        };
    let pick = |only_stable: bool, only_compatible: bool| {
        entries
            .iter()
            .filter(|e| !e.yanked)
            .filter(|e| !only_compatible || compatible(e))
            .filter_map(|e| e.version().ok())
            .filter(|v| !only_stable || v.pre.is_empty())
            .max()
    };
    let best = pick(true, true)
        .or_else(|| pick(false, true))
        .or_else(|| pick(true, false))
        .or_else(|| pick(false, false))?;
    if best.major == 0 && best.minor == 0 {
        Some(format!("0.0.{}", best.patch))
    } else if best.major == 0 {
        Some(format!("0.{}.{}", best.minor, best.patch))
    } else {
        Some(format!("{}.{}.{}", best.major, best.minor, best.patch))
    }
}

fn ensure_dep_table<'a>(
    doc: &'a mut DocumentMut,
    target: Option<&str>,
    section: &str,
) -> Result<&'a mut Table> {
    if let Some(cfg) = target {
        if doc.get("target").is_none() {
            let mut t = Table::new();
            t.set_implicit(true);
            doc["target"] = Item::Table(t);
        }
        let target_tbl = doc
            .get_mut("target")
            .and_then(Item::as_table_mut)
            .ok_or_else(|| anyhow!("cannot write [target] table"))?;
        if target_tbl.get(cfg).is_none() {
            let mut t = Table::new();
            t.set_implicit(true);
            target_tbl[cfg] = Item::Table(t);
        }
        let cfg_tbl = target_tbl
            .get_mut(cfg)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| anyhow!("cannot write [target.{cfg}] table"))?;
        if cfg_tbl.get(section).is_none() {
            cfg_tbl[section] = Item::Table(Table::new());
        }
        cfg_tbl
            .get_mut(section)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| anyhow!("cannot write [target.{cfg}.{section}]"))
    } else {
        if doc.get(section).is_none() {
            doc[section] = Item::Table(Table::new());
        }
        doc.get_mut(section)
            .and_then(Item::as_table_mut)
            .ok_or_else(|| anyhow!("cannot write [{section}]"))
    }
}

pub struct RemoveArgs<'a> {
    pub dependencies: Vec<String>,
    pub dev: bool,
    pub build: bool,
    pub target: Option<String>,
    pub package: Option<String>,
    pub manifest_path: Option<PathBuf>,
    pub dry_run: bool,
    pub reporter: &'a Reporter,
}

pub fn run_remove(args: RemoveArgs<'_>) -> Result<()> {
    let RemoveArgs {
        dependencies,
        dev,
        build,
        target,
        package,
        manifest_path,
        dry_run,
        reporter,
    } = args;
    let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
    let ws = manifest::load_workspace(&start)?;
    let target_pkg = select_single_package(&ws, package.as_deref())?;
    let manifest_file = target_pkg.manifest_dir.join("Cargo.toml");
    let mut doc = manifest::read_doc(&manifest_file)?;

    let sections: Vec<&str> = if dev {
        vec!["dev-dependencies"]
    } else if build {
        vec!["build-dependencies"]
    } else if target.is_some() {
        vec!["dependencies"]
    } else {
        vec!["dependencies", "dev-dependencies", "build-dependencies"]
    };

    for dep in &dependencies {
        let mut removed = false;
        if let Some(cfg) = &target {
            if let Some(cfg_tbl) = doc
                .get_mut("target")
                .and_then(Item::as_table_mut)
                .and_then(|t| t.get_mut(cfg))
                .and_then(Item::as_table_mut)
            {
                for section in &sections {
                    if let Some(tbl) = cfg_tbl.get_mut(section).and_then(Item::as_table_mut)
                        && tbl.remove(dep).is_some()
                    {
                        removed = true;
                    }
                }
            }
        } else {
            for section in &sections {
                if let Some(tbl) = doc.get_mut(section).and_then(Item::as_table_mut)
                    && tbl.remove(dep).is_some()
                {
                    removed = true;
                }
            }
        }
        if !removed {
            bail!(
                "the dependency `{dep}` could not be found in `{}`",
                display(&manifest_file)
            );
        }
        if dry_run {
            reporter.info(&format!(
                "would remove `{dep}` from {}",
                display(&manifest_file)
            ));
        } else {
            reporter.info(&format!("removed `{dep}` from {}", display(&manifest_file)));
        }
    }

    if !dry_run {
        fs::write(&manifest_file, doc.to_string())
            .with_context(|| format!("writing {}", manifest_file.display()))?;
    }
    Ok(())
}

fn select_single_package<'a>(
    ws: &'a manifest::Workspace,
    package: Option<&str>,
) -> Result<&'a manifest::Package> {
    match package {
        Some(name) => ws
            .packages
            .iter()
            .find(|p| p.name == name)
            .ok_or_else(|| anyhow!("package `{name}` not found in workspace")),
        None => {
            if ws.packages.len() == 1 {
                Ok(&ws.packages[0])
            } else {
                let cwd = std::env::current_dir().ok();
                if let Some(cwd) = cwd {
                    let canon = fs::canonicalize(cwd).ok();
                    if let Some(c) = canon
                        && let Some(p) = ws.packages.iter().find(|p| c.starts_with(&p.manifest_dir))
                    {
                        return Ok(p);
                    }
                }
                Ok(&ws.packages[0])
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_tree(
    path: Option<PathBuf>,
    manifest_path: Option<PathBuf>,
    depth: Option<usize>,
    invert: Vec<String>,
    prune: Vec<String>,
    edges: Vec<String>,
    prefix: &str,
    no_dedupe: bool,
    duplicates: bool,
    charset: Option<&str>,
    format: &str,
    packages: Vec<String>,
    workspace_all: bool,
    exclude: Vec<String>,
    features: Vec<String>,
    all_features: bool,
    no_default_features: bool,
    target: Option<String>,
    offline: bool,
    locked: bool,
    reporter: &Reporter,
) -> Result<()> {
    if !exclude.is_empty() && !workspace_all {
        bail!("--exclude can only be used together with --workspace");
    }
    if target.as_deref() == Some("all") {
        bail!("`--target all` is not supported yet; pass a single target triple");
    }
    let start = manifest_start(path, manifest_path);
    let ws = manifest::load_workspace(&start)?;
    let loaded = config::load(&ws.root).unwrap_or_default();
    let lock_path = loaded
        .resolver
        .lockfile_path
        .clone()
        .map(|p| if p.is_absolute() { p } else { ws.root.join(p) })
        .unwrap_or_else(|| ws.root.join(lockfile::FILE_NAME));

    let lock = match Lockfile::load(&lock_path)? {
        Some(l) => l,
        None => {
            if locked {
                bail!("no Updraft.lock and --locked was passed");
            }
            let index = SparseIndex::open(offline)?;
            let store = crate::store::Store::open()?;
            let git = std::sync::Arc::new(crate::fetch::GitFetcher::new(
                store,
                offline,
                reporter.clone(),
            ));
            let opts = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
            let resolved = resolver::resolve(&ws, &index, None, &opts)?;
            let generated = Lockfile::from_resolve(&resolved);
            generated.save(&lock_path)?;
            generated
        }
    };

    let (allow_normal, allow_build, allow_dev) = parse_tree_edges(&edges);
    let max_depth = depth.unwrap_or(usize::MAX);
    let ascii = charset == Some("ascii");
    let edges_filtered = !(allow_normal && allow_build && allow_dev);
    let feature_aware =
        !features.is_empty() || all_features || no_default_features || target.is_some();
    let mut lock = if feature_aware || edges_filtered {
        let plat = match target.as_deref() {
            Some("host") | None => platform::Platform::host()?,
            Some(triple) => platform::Platform::for_target(triple)?,
        };
        let index = SparseIndex::open(offline)?;
        let git = std::sync::Arc::new(crate::fetch::GitFetcher::new(
            crate::store::Store::open()?,
            offline,
            reporter.clone(),
        ));
        let mut opts = resolver::ResolveOptions::new(plat).with_git(git);
        opts.forced_features = features.iter().cloned().collect();
        opts.all_features = all_features;
        opts.no_default_features = no_default_features;
        opts.incompatible_rust_versions = loaded.resolver.incompatible_rust_versions.clone();
        let resolved = resolver::resolve(&ws, &index, Some(&lock), &opts)?;
        let mut generated = Lockfile::from_resolve(&resolved);
        for node in resolved.nodes.values() {
            if let Some(pkg) = generated.packages.get_mut(&node.id.to_string()) {
                pkg.dependencies.retain(|alias, _| {
                    match node.dependencies.get(alias).map(|edge| edge.kind.as_str()) {
                        Some("build") => allow_build,
                        Some("dev") => allow_dev,
                        _ => allow_normal,
                    }
                });
            }
        }
        generated
    } else {
        lock
    };

    // Cargo.lock stores short dependency names; map them to full package keys.
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for key in lock.packages.keys() {
        if let Ok((name, _, _)) = lockfile::parse_key(key) {
            by_name.entry(name).or_default().push(key.clone());
        }
    }
    for pkg in lock.packages.values_mut() {
        let deps = std::mem::take(&mut pkg.dependencies);
        for (alias, dep) in deps {
            let full = if dep.contains(" (") {
                dep
            } else {
                by_name
                    .get(&dep)
                    .and_then(|keys| keys.first())
                    .cloned()
                    .unwrap_or(dep)
            };
            pkg.dependencies.insert(alias, full);
        }
    }

    // Build reverse adjacency if `-i` or `-d` is requested.
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, pkg) in &lock.packages {
        for dep in pkg.dependencies.values() {
            parents.entry(dep.clone()).or_default().push(k.clone());
        }
    }

    let mut targets: Vec<String> = Vec::new();
    if duplicates {
        let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (k, pkg) in &lock.packages {
            by_name.entry(&pkg.name).or_default().push(k);
        }
        for (_, keys) in by_name {
            if keys.len() > 1 {
                for k in keys {
                    targets.push(k.to_owned());
                }
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
    } else if !invert.is_empty() {
        for spec in &invert {
            for k in lock.packages.keys() {
                if k.contains(spec) {
                    targets.push(k.clone());
                }
            }
        }
        if targets.is_empty() {
            bail!("package `{}` not found in lockfile", invert[0]);
        }
    } else if !packages.is_empty() {
        for name in &packages {
            let key = lock
                .packages
                .keys()
                .find(|k| k.starts_with(&format!("{name} ")))
                .cloned()
                .ok_or_else(|| anyhow!("package `{name}` not found in Updraft.lock"))?;
            targets.push(key);
        }
    } else if workspace_all {
        for pkg in ws.packages.iter().filter(|p| !exclude.contains(&p.name)) {
            if let Some(key) = lock
                .packages
                .keys()
                .find(|k| k.starts_with(&format!("{} ", pkg.name)) && k.contains("workspace+"))
            {
                targets.push(key.clone());
            }
        }
    } else if let Some(first) = ws.packages.first()
        && let Some(key) = lock
            .packages
            .keys()
            .find(|k| k.starts_with(&format!("{} ", first.name)) && k.contains("workspace+"))
    {
        targets.push(key.clone());
    }

    let inverted = duplicates || !invert.is_empty();
    let mut visited = BTreeSet::new();
    for root in targets {
        let mut stack = Vec::new();
        print_tree_node(
            &lock,
            &parents,
            &root,
            0,
            max_depth,
            inverted,
            &prune,
            prefix,
            no_dedupe,
            ascii,
            format,
            &mut stack,
            &mut visited,
            "",
            true,
        );
    }
    Ok(())
}

fn parse_tree_edges(edges: &[String]) -> (bool, bool, bool) {
    if edges.is_empty() {
        return (true, true, true);
    }
    if edges.iter().any(|e| e.starts_with("no-")) {
        let mut normal = true;
        let mut build = true;
        let mut dev = true;
        for e in edges {
            match e.as_str() {
                "no-normal" => normal = false,
                "no-build" => build = false,
                "no-dev" => dev = false,
                _ => {}
            }
        }
        return (normal, build, dev);
    }
    let mut normal = false;
    let mut build = false;
    let mut dev = false;
    for e in edges {
        match e.as_str() {
            "all" => return (true, true, true),
            "normal" => normal = true,
            "build" => build = true,
            "dev" => dev = true,
            _ => {}
        }
    }
    (normal, build, dev)
}

#[allow(clippy::too_many_arguments)]
fn print_tree_node(
    lock: &Lockfile,
    parents: &BTreeMap<String, Vec<String>>,
    key: &str,
    depth: usize,
    max_depth: usize,
    inverted: bool,
    prune: &[String],
    prefix_mode: &str,
    no_dedupe: bool,
    ascii: bool,
    format: &str,
    stack: &mut Vec<String>,
    visited: &mut BTreeSet<String>,
    indent: &str,
    is_last: bool,
) {
    if depth > max_depth {
        return;
    }
    let Some(pkg) = lock.packages.get(key) else {
        return;
    };
    if prune.iter().any(|p| pkg.name == *p || key.contains(p)) {
        return;
    }

    let formatted = format_tree_label(pkg, format);
    let already_seen = !no_dedupe && visited.contains(key);
    let children_raw: Vec<String> = if inverted {
        parents.get(key).cloned().unwrap_or_default()
    } else {
        pkg.dependencies.values().cloned().collect()
    };
    let star = if already_seen && !children_raw.is_empty() {
        " (*)"
    } else {
        ""
    };

    let branch = match prefix_mode {
        "none" => String::new(),
        "depth" => format!("{depth}"),
        _ if depth == 0 => String::new(),
        _ if ascii => {
            if is_last {
                format!("{indent}`-- ")
            } else {
                format!("{indent}|-- ")
            }
        }
        _ => {
            if is_last {
                format!("{indent}└── ")
            } else {
                format!("{indent}├── ")
            }
        }
    };
    println!("{branch}{formatted}{star}");

    if already_seen || stack.iter().any(|item| item == key) || depth == max_depth {
        return;
    }
    visited.insert(key.to_owned());
    stack.push(key.to_owned());

    let next_indent = if depth == 0 || prefix_mode != "indent" {
        indent.to_owned()
    } else if ascii {
        format!("{indent}{}", if is_last { "    " } else { "|   " })
    } else {
        format!("{indent}{}", if is_last { "    " } else { "│   " })
    };

    let total = children_raw.len();
    for (idx, child) in children_raw.into_iter().enumerate() {
        print_tree_node(
            lock,
            parents,
            &child,
            depth + 1,
            max_depth,
            inverted,
            prune,
            prefix_mode,
            no_dedupe,
            ascii,
            format,
            stack,
            visited,
            &next_indent,
            idx + 1 == total,
        );
    }
    stack.pop();
}

fn format_tree_label(pkg: &LockedPackage, format: &str) -> String {
    let base = format!("{} v{}", pkg.name, pkg.version);
    if format == "{p}" {
        base
    } else {
        format
            .replace("{p}", &base)
            .replace("{lib}", &pkg.name.replace('-', "_"))
            .replace("{name}", &pkg.name)
            .replace("{version}", &pkg.version)
    }
}

pub fn run_info(spec: &str, registry: Option<&str>, index: Option<&str>) -> Result<()> {
    let (name, wanted_ver) = match spec.split_once('@') {
        Some((n, v)) => (n, Some(v)),
        None => (spec, None),
    };

    match registry_mod::crate_info(name, registry, index, Path::new(".")) {
        Ok(info) => {
            let krate = info.get("crate").unwrap_or(&info);
            let cname = krate.get("name").and_then(Value::as_str).unwrap_or(name);
            let max_ver = krate
                .get("max_stable_version")
                .or_else(|| krate.get("max_version"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let desc = krate
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            if desc.is_empty() {
                println!("{cname}");
            } else {
                println!("{cname} # {desc}");
            }

            let ver_entry = info
                .get("versions")
                .and_then(Value::as_array)
                .and_then(|vers| {
                    if let Some(w) = wanted_ver {
                        vers.iter()
                            .find(|v| v.get("num").and_then(Value::as_str) == Some(w))
                    } else {
                        vers.iter()
                            .find(|v| v.get("num").and_then(Value::as_str) == Some(max_ver))
                            .or_else(|| vers.first())
                    }
                });
            let shown_ver = ver_entry
                .and_then(|v| v.get("num").and_then(Value::as_str))
                .unwrap_or(max_ver);
            println!("version: {shown_ver} (latest {max_ver})");
            if let Some(license) = ver_entry
                .and_then(|v| v.get("license").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            {
                println!("license: {license}");
            }
            if let Some(msrv) = ver_entry
                .and_then(|v| v.get("rust_version").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            {
                println!("rust-version: {msrv}");
            }
            println!("crates.io: https://crates.io/crates/{cname}/{shown_ver}");
            if let Some(repo) = krate
                .get("repository")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                println!("repository: {repo}");
            }
            if let Some(doc) = krate
                .get("documentation")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                println!("documentation: {doc}");
            }
            if let Some(features) =
                ver_entry.and_then(|v| v.get("features").and_then(Value::as_object))
                && !features.is_empty()
            {
                println!("features:");
                for (k, v) in features {
                    let list = v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    println!("  {k} = [{list}]");
                }
            }
            Ok(())
        }
        Err(api_err) => {
            if let Ok(Some(lock)) = Lockfile::load(Path::new(lockfile::FILE_NAME))
                && let Some(package) = lock
                    .packages
                    .values()
                    .find(|p| p.name == name || p.name.contains(name))
            {
                println!("{} v{} ({})", package.name, package.version, package.source);
                return Ok(());
            }
            Err(api_err)
        }
    }
}

pub fn run_pkgid(
    spec: Option<&str>,
    package: Option<&str>,
    manifest_path: Option<PathBuf>,
) -> Result<()> {
    let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
    let query = spec.or(package);
    if let Ok(ws) = manifest::load_workspace(&start) {
        let lock_path = ws.root.join(lockfile::FILE_NAME);
        if let Ok(Some(lock)) = Lockfile::load(&lock_path) {
            if let Some(q) = query {
                if let Some(pkg) = lock
                    .packages
                    .values()
                    .find(|p| p.name == q || format!("{}@{}", p.name, p.version) == q)
                    .or_else(|| lock.packages.values().find(|p| p.name.contains(q)))
                {
                    println!("{}#{}@{}", pkg.source, pkg.name, pkg.version);
                    return Ok(());
                }
            } else if let Some(first) = ws.packages.first() {
                println!(
                    "{}#{}@{}",
                    path_url(&first.manifest_dir),
                    first.name,
                    first.version
                );
                return Ok(());
            }
        }
        let pkg = select_single_package(&ws, query)?;
        println!(
            "{}#{}@{}",
            path_url(&pkg.manifest_dir),
            pkg.name,
            pkg.version
        );
        return Ok(());
    }
    let lock = Lockfile::load(Path::new(lockfile::FILE_NAME))?
        .ok_or_else(|| anyhow!("no Cargo.toml or Updraft.lock in the current directory"))?;
    let q = query.ok_or_else(|| anyhow!("specify a package spec"))?;
    let pkg = lock
        .packages
        .values()
        .find(|p| p.name == q || p.name.contains(q))
        .ok_or_else(|| anyhow!("package `{q}` not found in Updraft.lock"))?;
    println!("{}#{}@{}", pkg.source, pkg.name, pkg.version);
    Ok(())
}

pub fn install_tracker_path(bin_dir: &Path) -> PathBuf {
    bin_dir.parent().unwrap_or(bin_dir).join(".crates.toml")
}

pub fn record_installed(bin_dir: &Path, pkg_key: &str, binaries: &[PathBuf]) -> Result<()> {
    let tracker = install_tracker_path(bin_dir);
    if let Some(parent) = tracker.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut doc: DocumentMut = fs::read_to_string(&tracker)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    if doc.get("v1").and_then(Item::as_table_like).is_none() {
        doc["v1"] = Item::Table(Table::new());
    }
    let mut arr = toml_edit::Array::new();
    for b in binaries {
        if let Some(name) = b.file_name().and_then(|n| n.to_str()) {
            arr.push(name);
        }
    }
    doc["v1"][pkg_key] = Item::Value(toml_edit::Value::Array(arr));
    fs::write(&tracker, doc.to_string())?;
    Ok(())
}

pub fn list_installed(bin_dir: &Path) -> Result<()> {
    let tracker = install_tracker_path(bin_dir);
    let Ok(text) = fs::read_to_string(&tracker) else {
        return Ok(());
    };
    let doc: DocumentMut = text.parse()?;
    if let Some(v1) = doc.get("v1").and_then(Item::as_table_like) {
        for (pkg, bins) in v1.iter() {
            println!("{pkg}:");
            if let Some(arr) = bins.as_array() {
                for b in arr.iter().filter_map(|v| v.as_str()) {
                    println!("    {b}");
                }
            }
        }
    }
    Ok(())
}

pub fn uninstall_tracked(
    bin_dir: &Path,
    specs: &[String],
    bin_filter: &[String],
    reporter: &Reporter,
) -> Result<()> {
    let tracker = install_tracker_path(bin_dir);
    let mut doc: Option<DocumentMut> = fs::read_to_string(&tracker)
        .ok()
        .and_then(|s| s.parse().ok());

    for spec in specs {
        let mut removed_any = false;
        if let Some(ref mut d) = doc
            && let Some(v1) = d.get_mut("v1").and_then(Item::as_table_mut)
        {
            let matching: Vec<String> = v1
                .iter()
                .filter(|(k, _)| k.starts_with(&format!("{spec} ")))
                .map(|(k, _)| k.to_owned())
                .collect();
            for key in matching {
                let bins: Vec<String> = v1
                    .get(&key)
                    .and_then(Item::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut remaining = Vec::new();
                for b in bins {
                    let should_rm = bin_filter.is_empty()
                        || bin_filter
                            .iter()
                            .any(|f| b == *f || b == format!("{f}.exe"));
                    if should_rm {
                        let path = bin_dir.join(&b);
                        if path.exists() {
                            let _ = fs::remove_file(&path);
                        }
                        reporter.info(&format!("Removing {}", display(&path)));
                        removed_any = true;
                    } else {
                        remaining.push(b);
                    }
                }
                if remaining.is_empty() {
                    v1.remove(&key);
                } else {
                    let mut arr = toml_edit::Array::new();
                    for r in remaining {
                        arr.push(r.as_str());
                    }
                    v1[&key] = Item::Value(toml_edit::Value::Array(arr));
                }
            }
        }
        if !removed_any && let Ok(entries) = fs::read_dir(bin_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let stem = Path::new(&name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&name);
                if stem == spec || name.starts_with(spec) {
                    let _ = fs::remove_file(entry.path());
                    reporter.info(&format!("Removing {}", display(&entry.path())));
                    removed_any = true;
                }
            }
        }
        if !removed_any {
            bail!("package `{spec}` is not installed");
        }
    }

    if let Some(d) = doc {
        let _ = fs::write(&tracker, d.to_string());
    }
    Ok(())
}

pub fn parse_crate_spec(
    spec: &str,
    version_flag: Option<&str>,
) -> Result<(String, Option<String>)> {
    if let Some((name, ver)) = spec.split_once('@') {
        if version_flag.is_some() {
            bail!("cannot specify both `@{ver}` and `--version`");
        }
        let _ = semver::VersionReq::parse(ver)
            .or_else(|_| Version::parse(ver).map(|_| semver::VersionReq::STAR))?;
        Ok((name.to_owned(), Some(ver.to_owned())))
    } else {
        Ok((spec.to_owned(), version_flag.map(str::to_owned)))
    }
}
