//! Hierarchical configuration: every parent directory from the workspace up to
//! the root may contain `.updraft/config.toml`, with `$UPDRAFT_HOME/config.toml`
//! as the lowest-priority default. Scalars use the nearest value, arrays are
//! concatenated, and `include` files are loaded before the file's own values.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item};

pub const FILE_NAME: &str = "config.toml";

static OVERRIDES: OnceLock<Vec<String>> = OnceLock::new();

pub fn set_overrides(values: &[String]) {
    let _ = OVERRIDES.set(values.to_vec());
}

fn overrides() -> &'static [String] {
    OVERRIDES.get().map(Vec::as_slice).unwrap_or(&[])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AliasValue {
    Simple(String),
    Args(Vec<String>),
}

impl AliasValue {
    pub fn args(&self) -> Vec<String> {
        match self {
            Self::Simple(value) => value.split_whitespace().map(str::to_owned).collect(),
            Self::Args(values) => values.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub build: BuildConfig,
    pub remote: RemoteConfig,
    pub registry: RegistryConfig,
    #[serde(default)]
    pub registries: BTreeMap<String, RegistryConfig>,
    #[serde(default)]
    pub alias: BTreeMap<String, AliasValue>,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, EnvValue>,
    #[serde(default)]
    pub target: BTreeMap<String, TargetConfig>,
    #[serde(default)]
    pub source: BTreeMap<String, SourceConfig>,
    #[serde(default)]
    pub profile: BTreeMap<String, ProfileConfig>,

    #[serde(rename = "path-bases", default)]
    pub path_bases: PathBasesConfig,
    #[serde(default)]
    pub resolver: ResolverConfig,
    #[serde(default)]
    pub net: NetConfig,
    #[serde(default)]
    pub http: HttpConfig,
    #[serde(default)]
    pub doc: DocConfig,
    #[serde(default)]
    pub install: InstallConfig,
    #[serde(default, rename = "cargo-new")]
    pub cargo_new: CargoNewConfig,
    #[serde(default)]
    pub term: TermConfig,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default, rename = "future-incompat-report")]
    pub future_incompat_report: FutureIncompatConfig,
    #[serde(default, rename = "credential-alias")]
    pub credential_alias: BTreeMap<String, String>,
    #[serde(default)]
    pub paths: Vec<PathBuf>,
    #[serde(default)]
    pub patch: BTreeMap<String, BTreeMap<String, PatchEntry>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetConfig {
    pub retry: Option<usize>,
    #[serde(rename = "git-fetch-with-cli")]
    pub git_fetch_with_cli: Option<bool>,
    pub offline: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    pub debug: Option<bool>,
    pub proxy: Option<String>,
    pub timeout: Option<usize>,
    pub cainfo: Option<PathBuf>,
    #[serde(rename = "proxy-cainfo")]
    pub proxy_cainfo: Option<PathBuf>,
    #[serde(rename = "check-revoke")]
    pub check_revoke: Option<bool>,
    #[serde(rename = "ssl-version")]
    pub ssl_version: Option<String>,
    #[serde(rename = "low-speed-limit")]
    pub low_speed_limit: Option<usize>,
    pub multiplexing: Option<bool>,
    #[serde(rename = "user-agent")]
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DocConfig {
    pub browser: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallConfig {
    pub root: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CargoNewConfig {
    pub vcs: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TermConfig {
    pub quiet: Option<bool>,
    pub verbose: Option<bool>,
    pub color: Option<String>,
    pub unicode: Option<bool>,
}

/// Named path bases for path dependencies (`add --base` / `base = "..."`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PathBasesConfig {
    #[serde(flatten)]
    pub bases: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    #[serde(rename = "auto-clean-frequency")]
    pub auto_clean_frequency: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FutureIncompatConfig {
    pub frequency: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PatchEntry {
    pub path: Option<PathBuf>,
    pub git: Option<String>,
    pub rev: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileConfig {
    pub inherits: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    #[serde(rename = "opt-level")]
    pub opt_level: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub debug: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    #[serde(rename = "debug-assertions")]
    pub debug_assertions: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    #[serde(rename = "overflow-checks")]
    pub overflow_checks: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub lto: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    #[serde(rename = "codegen-units")]
    pub codegen_units: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub panic: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub strip: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub rpath: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    pub incremental: Option<String>,
    #[serde(default, deserialize_with = "scalar_string")]
    #[serde(rename = "split-debuginfo")]
    pub split_debuginfo: Option<String>,
    #[serde(default, rename = "build-override")]
    pub build_override: Option<Box<ProfileConfig>>,
    #[serde(default)]
    pub package: BTreeMap<String, ProfileConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ResolverConfig {
    #[serde(rename = "lockfile-path")]
    pub lockfile_path: Option<PathBuf>,
    #[serde(rename = "incompatible-rust-versions")]
    pub incompatible_rust_versions: Option<String>,
    #[serde(rename = "incompatible-publish-age")]
    pub incompatible_publish_age: Option<String>,
}

fn scalar_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Scalar {
        Text(String),
        Number(i64),
        Flag(bool),
    }
    Ok(match Option::<Scalar>::deserialize(deserializer)? {
        Some(Scalar::Text(value)) => Some(value),
        Some(Scalar::Number(value)) => Some(value.to_string()),
        Some(Scalar::Flag(value)) => Some(value.to_string()),
        None => None,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvValue {
    Simple(String),
    Detailed {
        value: String,
        #[serde(default)]
        force: bool,
        #[serde(default)]
        relative: bool,
    },
}

impl EnvValue {
    pub fn value(&self) -> &str {
        match self {
            Self::Simple(value) => value,
            Self::Detailed { value, .. } => value,
        }
    }

    pub fn force(&self) -> bool {
        matches!(self, Self::Detailed { force: true, .. })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetConfig {
    pub linker: Option<String>,
    pub runner: Option<String>,
    #[serde(default, deserialize_with = "string_or_array")]
    pub rustflags: Vec<String>,
    #[serde(default, deserialize_with = "string_or_array")]
    pub rustdocflags: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceConfig {
    #[serde(rename = "replace-with")]
    pub replace_with: Option<String>,
    pub directory: Option<PathBuf>,
    pub registry: Option<String>,
    #[serde(rename = "local-registry")]
    pub local_registry: Option<PathBuf>,
    pub git: Option<String>,
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub rev: Option<String>,
}

fn string_or_array<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Value::deserialize(deserializer)? {
        Value::One(value) => vec![value],
        Value::Many(values) => values,
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    #[serde(rename = "target-dir")]
    pub target_dir: Option<PathBuf>,
    pub jobs: Option<usize>,
    pub offline: Option<bool>,
    pub incremental: Option<bool>,
    pub rustflags: Option<Vec<String>>,
    pub rustdocflags: Option<Vec<String>>,
    pub target: Option<Vec<String>>,
    pub release: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteConfig {
    pub cache: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RegistryConfig {
    pub default: Option<String>,
    pub index: Option<String>,
    pub protocol: Option<String>,
}

pub fn home_dir() -> PathBuf {
    env::var_os("UPDRAFT_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".updraft")
}

pub fn global_path() -> PathBuf {
    home_dir().join(FILE_NAME)
}

pub fn project_path(start: &Path) -> Option<PathBuf> {
    let mut directory = if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent().unwrap_or(start).to_path_buf()
    };
    loop {
        let candidate = directory.join(".updraft").join(FILE_NAME);
        if candidate.is_file() {
            return Some(candidate);
        }
        if !directory.pop() {
            return None;
        }
    }
}

fn parse_document(path: &Path) -> Result<DocumentMut> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.parse::<DocumentMut>()
        .with_context(|| format!("parsing {}", path.display()))
}

pub fn read(path: &Path) -> Result<Config> {
    let document = parse_document(path)?;
    toml_edit::de::from_str(&document.to_string())
        .with_context(|| format!("deserializing {}", path.display()))
}

/// Merges `source` into `target`: scalars overwrite, arrays concatenate,
/// tables merge recursively.
fn merge_document(target: &mut DocumentMut, source: &DocumentMut) {
    for (key, item) in source.iter() {
        match (target.get_mut(key), item) {
            (Some(Item::Value(existing)), Item::Value(incoming)) => {
                if let (Some(left), Some(right)) = (existing.as_array_mut(), incoming.as_array()) {
                    for value in right.iter() {
                        left.push(value.clone());
                    }
                } else {
                    *existing = incoming.clone();
                }
            }
            (Some(Item::Table(existing)), Item::Table(incoming)) => {
                merge_tables(existing, incoming);
            }
            (Some(_), _) | (None, _) => {
                target[key] = item.clone();
            }
        }
    }
}

fn merge_tables(target: &mut toml_edit::Table, source: &toml_edit::Table) {
    for (key, item) in source.iter() {
        match (target.get_mut(key), item) {
            (Some(Item::Value(existing)), Item::Value(incoming)) => {
                if let (Some(left), Some(right)) = (existing.as_array_mut(), incoming.as_array()) {
                    for value in right.iter() {
                        left.push(value.clone());
                    }
                } else {
                    *existing = incoming.clone();
                }
            }
            (Some(Item::Table(existing)), Item::Table(incoming)) => {
                merge_tables(existing, incoming)
            }
            _ => {
                target[key] = item.clone();
            }
        }
    }
}

fn load_with_includes(path: &Path, seen: &mut Vec<PathBuf>) -> Result<DocumentMut> {
    let document = parse_document(path)?;
    let mut merged = DocumentMut::new();
    let includes: Vec<String> = document
        .get("include")
        .and_then(Item::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let base = path.parent().unwrap_or(Path::new("."));
    for entry in includes {
        let included = if let Some(inner) = entry.strip_prefix('{') {
            let _ = inner;
            continue;
        } else {
            base.join(&entry)
        };
        if included.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        if seen.contains(&included) {
            continue;
        }
        seen.push(included.clone());
        let nested = load_with_includes(&included, seen)?;
        merge_document(&mut merged, &nested);
    }
    merge_document(&mut merged, &document);
    Ok(merged)
}

/// All config files, from lowest to highest precedence.
fn config_paths(start: &Path) -> Vec<PathBuf> {
    let absolute = fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let mut paths: Vec<PathBuf> = Some(global_path())
        .filter(|path| path.is_file())
        .into_iter()
        .collect();
    let mut directory = if absolute.is_dir() {
        absolute
    } else {
        absolute.parent().unwrap_or(&absolute).to_path_buf()
    };
    let mut ancestors = Vec::new();
    loop {
        ancestors.push(directory.join(".updraft").join(FILE_NAME));
        if !directory.pop() {
            break;
        }
    }
    ancestors.reverse();
    paths.extend(ancestors.into_iter().filter(|path| path.is_file()));
    paths
}

fn environment_document() -> DocumentMut {
    const KEYS: &[(&str, &str)] = &[
        ("UPDRAFT_BUILD_TARGET_DIR", "build.target-dir"),
        ("UPDRAFT_BUILD_JOBS", "build.jobs"),
        ("UPDRAFT_BUILD_OFFLINE", "build.offline"),
        ("UPDRAFT_BUILD_INCREMENTAL", "build.incremental"),
        ("UPDRAFT_BUILD_RUSTFLAGS", "build.rustflags"),
        ("UPDRAFT_BUILD_RELEASE", "build.release"),
        ("UPDRAFT_REMOTE_CACHE", "remote.cache"),
        ("UPDRAFT_REGISTRY_DEFAULT", "registry.default"),
    ];
    let mut doc = DocumentMut::new();
    for (variable, key) in KEYS {
        if let Ok(value) = env::var(variable) {
            set_in_document(&mut doc, key, &value);
        }
    }
    doc
}

fn set_in_document(doc: &mut DocumentMut, key: &str, value: &str) {
    let segments: Vec<&str> = key.split('.').collect();
    if segments.len() == 1 {
        doc[segments[0]] = value_item(value);
        return;
    }
    let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
    for segment in &segments[..segments.len() - 1] {
        if table.get(segment).and_then(Item::as_table_like).is_none() {
            table.insert(segment, Item::Table(toml_edit::Table::new()));
        }
        if let Some(next) = table.get_mut(segment).and_then(Item::as_table_like_mut) {
            table = next;
        } else {
            return;
        }
    }
    table.insert(segments[segments.len() - 1], value_item(value));
}

fn overrides_document() -> DocumentMut {
    let mut doc = DocumentMut::new();
    for argument in overrides() {
        if let Some((key, value)) = argument.split_once('=') {
            set_in_document(&mut doc, key.trim(), value.trim());
        } else if Path::new(argument).is_file()
            && let Ok(extra) = load_with_includes(Path::new(argument), &mut Vec::new())
        {
            merge_document(&mut doc, &extra);
        }
    }
    doc
}

/// Loads all layers and deserializes them.
pub fn load(start: &Path) -> Result<Config> {
    let merged = load_merged_document(start)?;
    toml_edit::de::from_str(&merged.to_string()).context("deserializing merged configuration")
}

/// Like [`load`], but also reads `[profile.*]` from the workspace root
/// `Cargo.toml`. The manifest profiles have the lowest precedence: the
/// `.updraft/config.toml` layers, environment and `--config` still win, which
/// matches Cargo's "config overrides the manifest" rule.
pub fn load_for_workspace(workspace_root: &Path) -> Result<Config> {
    let layers = load_merged_document(workspace_root)?;
    let mut merged = manifest_profile_document(&workspace_root.join("Cargo.toml"));
    merge_document(&mut merged, &layers);
    toml_edit::de::from_str(&merged.to_string()).context("deserializing merged configuration")
}

/// `[profile.*]` of a `Cargo.toml`, as a standalone document.
fn manifest_profile_document(manifest: &Path) -> DocumentMut {
    let mut document = DocumentMut::new();
    let Ok(text) = fs::read_to_string(manifest) else {
        return document;
    };
    let Ok(parsed) = text.parse::<DocumentMut>() else {
        return document;
    };
    if let Some(profile) = parsed.get("profile") {
        document.insert("profile", profile.clone());
    }
    document
}

/// Loads all config layers into a merged TOML document.
pub fn load_merged_document(start: &Path) -> Result<DocumentMut> {
    let mut merged = DocumentMut::new();
    let mut seen = Vec::new();
    for path in config_paths(start) {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        let layer = load_with_includes(&path, &mut seen)?;
        merge_document(&mut merged, &layer);
    }
    merge_document(&mut merged, &environment_document());
    merge_document(&mut merged, &overrides_document());
    Ok(merged)
}

/// Returns `(origin_label, document)` pairs from lowest to highest precedence.
pub fn load_layer_documents(start: &Path) -> Result<Vec<(String, DocumentMut)>> {
    let mut layers = Vec::new();
    let mut seen = Vec::new();
    for path in config_paths(start) {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        let layer = load_with_includes(&path, &mut seen)?;
        layers.push((path.display().to_string(), layer));
    }
    let env_doc = environment_document();
    if !env_doc.is_empty() {
        layers.push(("environment".to_owned(), env_doc));
    }
    let cli_doc = overrides_document();
    if !cli_doc.is_empty() {
        layers.push(("--config".to_owned(), cli_doc));
    }
    Ok(layers)
}

/// Extracts an item at a dotted key path (e.g. `build.jobs`) from a TOML document.
pub fn get_item<'a>(doc: &'a DocumentMut, key: &str) -> Option<&'a Item> {
    let mut current: &Item = doc.as_item();
    for segment in key.split('.') {
        current = current.as_table_like()?.get(segment)?;
    }
    Some(current)
}

fn value_item(value: &str) -> Item {
    if let Ok(integer) = value.parse::<i64>() {
        toml_edit::value(integer)
    } else if let Ok(boolean) = value.parse::<bool>() {
        toml_edit::value(boolean)
    } else {
        toml_edit::value(value)
    }
}

pub fn flatten(config: &Config) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let build = &config.build;
    if let Some(value) = &build.target_dir {
        out.insert(
            "build.target-dir".into(),
            value.to_string_lossy().into_owned(),
        );
    }
    if let Some(value) = build.jobs {
        out.insert("build.jobs".into(), value.to_string());
    }
    if let Some(value) = build.offline {
        out.insert("build.offline".into(), value.to_string());
    }
    if let Some(value) = build.incremental {
        out.insert("build.incremental".into(), value.to_string());
    }
    if let Some(values) = &build.rustflags {
        out.insert("build.rustflags".into(), values.join(" "));
    }
    if let Some(values) = &build.rustdocflags {
        out.insert("build.rustdocflags".into(), values.join(" "));
    }
    if let Some(values) = &build.target {
        out.insert("build.target".into(), values.join(" "));
    }
    if let Some(value) = build.release {
        out.insert("build.release".into(), value.to_string());
    }
    if let Some(value) = &config.remote.cache {
        out.insert("remote.cache".into(), value.to_string_lossy().into_owned());
    }
    if let Some(value) = &config.registry.default {
        out.insert("registry.default".into(), value.clone());
        if let Some(registry) = config.registries.get(value)
            && let Some(index) = &registry.index
        {
            out.insert("registry.index".into(), index.clone());
        }
    }
    for (name, value) in &config.env {
        out.insert(format!("env.{name}"), value.value().to_owned());
    }
    for (name, target) in &config.target {
        if !target.rustflags.is_empty() {
            out.insert(
                format!("target.{name}.rustflags"),
                target.rustflags.join(" "),
            );
        }
        if let Some(linker) = &target.linker {
            out.insert(format!("target.{name}.linker"), linker.clone());
        }
        if let Some(runner) = &target.runner {
            out.insert(format!("target.{name}.runner"), runner.clone());
        }
    }
    for (name, source) in &config.source {
        if let Some(directory) = &source.directory {
            out.insert(
                format!("source.{name}.directory"),
                directory.to_string_lossy().into_owned(),
            );
        }
        if let Some(replace) = &source.replace_with {
            out.insert(format!("source.{name}.replace-with"), replace.clone());
        }
    }
    for (name, profile) in &config.profile {
        for (key, value) in [
            ("inherits", &profile.inherits),
            ("opt-level", &profile.opt_level),
            ("debug", &profile.debug),
            ("debug-assertions", &profile.debug_assertions),
            ("overflow-checks", &profile.overflow_checks),
            ("lto", &profile.lto),
        ] {
            if let Some(value) = value {
                out.insert(format!("profile.{name}.{key}"), value.clone());
            }
        }
    }
    if let Some(path) = &config.resolver.lockfile_path {
        out.insert(
            "resolver.lockfile-path".into(),
            path.to_string_lossy().into_owned(),
        );
    }
    if let Some(value) = &config.resolver.incompatible_rust_versions {
        out.insert("resolver.incompatible-rust-versions".into(), value.clone());
    }
    for (name, value) in &config.alias {
        out.insert(format!("alias.{name}"), value.args().join(" "));
    }
    if let Some(value) = config.net.retry {
        out.insert("net.retry".into(), value.to_string());
    }
    if let Some(value) = config.net.offline {
        out.insert("net.offline".into(), value.to_string());
    }
    if let Some(value) = config.http.timeout {
        out.insert("http.timeout".into(), value.to_string());
    }
    if let Some(value) = &config.http.proxy {
        out.insert("http.proxy".into(), value.clone());
    }
    if let Some(value) = &config.http.user_agent {
        out.insert("http.user-agent".into(), value.clone());
    }
    if let Some(value) = &config.install.root {
        out.insert("install.root".into(), value.to_string_lossy().into_owned());
    }
    if let Some(value) = &config.cargo_new.vcs {
        out.insert("cargo-new.vcs".into(), value.clone());
    }
    if let Some(value) = &config.term.color {
        out.insert("term.color".into(), value.clone());
    }
    if let Some(value) = &config.cache.auto_clean_frequency {
        out.insert("cache.auto-clean-frequency".into(), value.clone());
    }
    if let Some(value) = &config.future_incompat_report.frequency {
        out.insert("future-incompat-report.frequency".into(), value.clone());
    }
    for (name, provider) in &config.credential_alias {
        out.insert(format!("credential-alias.{name}"), provider.clone());
    }
    for (name, entry) in &config.patch {
        for (package, patch) in entry {
            if let Some(path) = &patch.path {
                out.insert(
                    format!("patch.{name}.{package}.path"),
                    path.to_string_lossy().into_owned(),
                );
            }
        }
    }
    out
}

/// Writes a key with dotted sections using toml_edit, preserving other keys.
pub fn set(path: &Path, key: &str, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut doc: DocumentMut = fs::read_to_string(path)
        .unwrap_or_default()
        .parse()
        .unwrap_or_default();
    set_in_document(&mut doc, key, value);
    fs::write(path, doc.to_string()).with_context(|| format!("writing {}", path.display()))
}

pub fn unset(path: &Path, key: &str) -> Result<()> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(());
    };
    let mut doc: DocumentMut = text.parse()?;
    let segments: Vec<&str> = key.split('.').collect();
    if segments.len() == 1 {
        doc.remove(segments[0]);
    } else {
        let mut table: &mut dyn toml_edit::TableLike = doc.as_table_mut();
        for segment in &segments[..segments.len() - 1] {
            let Some(next) = table.get_mut(segment).and_then(Item::as_table_like_mut) else {
                return Ok(());
            };
            table = next;
        }
        table.remove(segments[segments.len() - 1]);
    }
    fs::write(path, doc.to_string())?;
    Ok(())
}
