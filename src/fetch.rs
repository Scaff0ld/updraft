//! Fetcher for registry crates.
//!
//! Downloads `.crate` files from static.crates.io, verifies the SHA256 provided
//! by the sparse index, stores the blob in the CAS and unpacks it into the store.
//! That way rustc compiles from our own sources.

use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    graph::SourceProvider,
    manifest::{TargetDef, read_targets},
    report::{Count, Reporter, State},
    resolver::{GitSourceProvider, PackageId, Resolve, SourceId},
    store::Store,
};

/// Provider for git checkouts, separate from the registry fetcher so it can
/// be used during resolution (before a `Resolve` is available).
pub struct GitFetcher {
    store: Store,
    offline: bool,
    reporter: Reporter,
}

impl GitFetcher {
    pub fn new(store: Store, offline: bool, reporter: Reporter) -> Self {
        Self {
            store,
            offline,
            reporter,
        }
    }

    pub fn checkout(&self, url: &str, rev: &str) -> Result<PathBuf> {
        if crate::sources::replaces_git(url)
            && let Some(root) = crate::sources::directory()
        {
            return vendored_git_dir(&root, url, rev).ok_or_else(|| {
                    anyhow!(
                        "{url}#{rev} is replaced by the vendored directory `{}` but is not in it (run `updraft vendor`)",
                        root.display()
                    )
                });
        }
        let key = blake3::hash(format!("{url}#{rev}").as_bytes())
            .to_hex()
            .to_string();
        let dir = self
            .store
            .root()
            .join("git")
            .join(&key[..2])
            .join(&key[2..]);
        if dir.join("Cargo.toml").is_file() {
            return Ok(dir);
        }
        if self.offline {
            return Err(anyhow!("offline and no checkout for {url}#{rev}"));
        }
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = dir.with_extension(format!("tmp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        self.reporter
            .status("fetch", State::Downloading, &format!("{url}#{rev}"), 0, 0);
        let status = Command::new("git")
            .args(["clone", "--quiet", url])
            .arg(&tmp)
            .status()
            .with_context(|| format!("cloning {url}"))?;
        if !status.success() {
            bail!("git clone failed for {url}");
        }

        let reference = rev
            .strip_prefix("tag:")
            .or_else(|| rev.strip_prefix("branch:"))
            .unwrap_or(rev);
        if !reference.is_empty() {
            let status = Command::new("git")
                .arg("-C")
                .arg(&tmp)
                .args(["checkout", "--quiet", reference])
                .status()
                .with_context(|| format!("checking out {url}#{reference}"))?;
            if !status.success() {
                bail!("git checkout failed for {url}#{reference}");
            }
        }

        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::rename(&tmp, &dir)?;
        Ok(dir)
    }
}

impl GitSourceProvider for GitFetcher {
    fn manifest(&self, url: &str, rev: &str) -> Result<PathBuf> {
        self.checkout(url, rev)
    }
}

/// Finds `name`/`version` inside a vendor directory produced by
/// `updraft vendor` (`<name>-<version>` or plain `<name>`).
pub fn vendored_dir(root: &Path, name: &str, version: &str) -> Option<PathBuf> {
    let versioned = root.join(format!("{name}-{version}"));
    if versioned.join("Cargo.toml").is_file() {
        return Some(versioned);
    }
    let plain = root.join(name);
    let text = fs::read_to_string(plain.join("Cargo.toml")).ok()?;
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    (doc.get("package")?.get("version")?.as_str()? == version).then_some(plain)
}

/// Directory of a vendored package that replaces or overlays the registry.
fn local_registry_dir(name: &str, version: &str) -> Option<PathBuf> {
    if let Some(root) = crate::sources::overlay()
        && let Some(dir) = vendored_dir(&root, name, version)
    {
        return Some(dir);
    }
    if crate::sources::replaces_crates_io() {
        let root = crate::sources::directory()?;
        return vendored_dir(&root, name, version);
    }
    None
}

/// Vendored git package, found through the `.updraft-vendor.json` provenance
/// file that `updraft vendor` writes next to it.
pub fn vendored_git_dir(root: &Path, url: &str, rev: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        let Ok(text) = fs::read_to_string(dir.join(".updraft-vendor.json")) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value.get("git").and_then(Value::as_str) == Some(url)
            && value.get("rev").and_then(Value::as_str) == Some(rev)
        {
            return Some(dir);
        }
    }
    None
}

pub struct Fetcher {
    store: Store,
    offline: bool,
    git: GitFetcher,
    reporter: Reporter,
    checksums: BTreeMap<PackageId, Option<String>>,
    agent: ureq::Agent,
}

impl Fetcher {
    pub fn new(store: Store, offline: bool, resolve: &Resolve, reporter: Reporter) -> Self {
        let checksums = resolve
            .nodes
            .values()
            .map(|node| (node.id.clone(), node.checksum.clone()))
            .collect();
        Self {
            git: GitFetcher::new(store.clone(), offline, reporter.clone()),
            reporter,
            store,
            offline,
            checksums,
            agent: crate::net::agent(Duration::from_secs(60)),
        }
    }

    /// Ensures a package's sources are present without parsing its manifest.
    /// The cached-plan path already has the unit graph, so only the raw sources
    /// are needed (and only when a fingerprint actually misses).
    pub fn ensure_source(&self, package: &PackageId) -> Result<()> {
        match &package.source {
            SourceId::Workspace(_) | SourceId::Path(_) => Ok(()),
            SourceId::Registry { .. } => {
                if local_registry_dir(&package.name, &package.version.to_string()).is_some() {
                    return Ok(());
                }
                let dir = self
                    .store
                    .src_dir(&package.name, &package.version.to_string());
                if dir.join("Cargo.toml").is_file() {
                    return Ok(());
                }
                self.fetch(package, &dir)
            }
            SourceId::Git { url, rev } => self.git.checkout(url, rev).map(|_| ()),
        }
    }

    pub fn ensure_sources(&self, resolve: &Resolve) -> Result<()> {
        for package in resolve.nodes.keys() {
            self.ensure_source(package)?;
        }
        Ok(())
    }

    fn fetch(&self, package: &PackageId, dest: &Path) -> Result<()> {
        if crate::sources::replaces_crates_io() {
            bail!(
                "package `{package}` is missing from the vendored directory that replaces crates.io (run `updraft vendor`)"
            );
        }
        if self.offline {
            bail!(
                "offline and no sources for `{package}` (run `updraft resolve` with network access)"
            );
        }
        let name = &package.name;
        let version = package.version.to_string();
        let url = match env::var("UPDRAFT_INDEX_URL") {
            Ok(index) if !index.is_empty() && index != "https://index.crates.io" => {
                let config_url = format!("{}/config.json", index.trim_end_matches('/'));
                let text = self
                    .agent
                    .get(&config_url)
                    .call()
                    .with_context(|| format!("fetching registry config from {index}"))?
                    .into_string()?;
                let config: Value = serde_json::from_str(&text)?;
                let template = config
                    .get("dl")
                    .and_then(Value::as_str)
                    .unwrap_or("https://static.crates.io/crates/{crate}/{crate}-{version}.crate");
                template
                    .replace("{crate}", name)
                    .replace("{version}", &version)
            }
            _ => format!("https://static.crates.io/crates/{name}/{name}-{version}.crate"),
        };
        self.reporter.status(
            "fetch",
            State::Downloading,
            &format!("{name} v{version}"),
            0,
            0,
        );
        let response = self
            .agent
            .get(&url)
            .call()
            .with_context(|| format!("downloading {package}"))?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .read_to_end(&mut bytes)
            .with_context(|| format!("reading {package}"))?;

        if let Some(Some(expected)) = self.checksums.get(package) {
            let actual = Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            if !actual.eq_ignore_ascii_case(expected) {
                bail!("checksum for {package} does not match: expected {expected}, got {actual}");
            }
        }

        let blob_hash = self.store.put_bytes(&bytes)?;
        let blob = self.store.blob_path(&blob_hash);
        let src_root = self.store.root().join("src");
        fs::create_dir_all(&src_root)?;
        let tmp = src_root.join(format!(".tmp-{}", blob_hash.0));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;

        let file = fs::File::open(&blob)?;
        let decoder = flate2::read::GzDecoder::new(file);
        tar::Archive::new(decoder)
            .unpack(&tmp)
            .with_context(|| format!("unpacking {package}"))?;

        let unpacked = tmp.join(format!("{name}-{version}"));
        if !unpacked.join("Cargo.toml").is_file() {
            bail!("the archive for {package} does not contain Cargo.toml at the expected path");
        }
        if dest.exists() {
            fs::remove_dir_all(dest)?;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&unpacked, dest)?;
        self.store.record_source(dest, &blob_hash)?;
        let _ = fs::remove_dir_all(&tmp);
        self.reporter.increment(Count::Fetched);
        Ok(())
    }
}

impl GitSourceProvider for Fetcher {
    fn manifest(&self, url: &str, rev: &str) -> Result<PathBuf> {
        self.git.manifest(url, rev)
    }
}

fn unpack_crate(bytes: &[u8], destination: &Path) -> Result<()> {
    let temporary = std::env::temp_dir().join(format!(
        "updraft-unpack-{}-{}",
        std::process::id(),
        blake3::hash(bytes).to_hex()
    ));
    let _ = fs::remove_dir_all(&temporary);
    fs::create_dir_all(&temporary)?;
    let decoder = flate2::read::GzDecoder::new(bytes);
    tar::Archive::new(decoder)
        .unpack(&temporary)
        .context("unpacking crate")?;
    let entries: Vec<PathBuf> = fs::read_dir(&temporary)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    let unpacked = entries
        .into_iter()
        .find(|path| path.join("Cargo.toml").is_file())
        .ok_or_else(|| anyhow!("crate archive has no Cargo.toml"))?;
    if destination.exists() {
        fs::remove_dir_all(destination)?;
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&unpacked, destination)?;
    let _ = fs::remove_dir_all(&temporary);
    Ok(())
}

impl SourceProvider for Fetcher {
    fn source(&self, package: &PackageId) -> Result<(PathBuf, Vec<TargetDef>)> {
        let dir = match &package.source {
            SourceId::Workspace(path) | SourceId::Path(path) => path.clone(),
            SourceId::Registry { .. } => {
                if let Some(dir) = local_registry_dir(&package.name, &package.version.to_string()) {
                    let targets = read_targets(&dir.join("Cargo.toml"))?;
                    return Ok((dir, targets));
                }
                let dir = self
                    .store
                    .src_dir(&package.name, &package.version.to_string());
                if !dir.join("Cargo.toml").is_file() {
                    if let Some(root) = env::var_os("UPDRAFT_SOURCE_LOCAL_REGISTRY") {
                        let archive = PathBuf::from(root)
                            .join(format!("{}-{}.crate", package.name, package.version));
                        if archive.is_file() {
                            unpack_crate(&fs::read(&archive)?, &dir)?;
                            let targets = read_targets(&dir.join("Cargo.toml"))?;
                            return Ok((dir, targets));
                        }
                    }
                    if let Some(url) = env::var_os("UPDRAFT_SOURCE_GIT") {
                        let rev = env::var("UPDRAFT_SOURCE_GIT_REV").unwrap_or_default();
                        let checkout = self.git.checkout(&url.to_string_lossy(), &rev)?;
                        let nested = checkout.join(format!("{}-{}", package.name, package.version));
                        let nested = if nested.is_dir() {
                            nested
                        } else {
                            checkout.join(&package.name)
                        };
                        if nested.join("Cargo.toml").is_file() {
                            let targets = read_targets(&nested.join("Cargo.toml"))?;
                            return Ok((nested, targets));
                        }
                    }
                    self.fetch(package, &dir)?;
                }
                dir
            }
            SourceId::Git { url, rev } => self.git.checkout(url, rev)?,
        };
        let targets = read_targets(&dir.join("Cargo.toml"))?;
        Ok((dir, targets))
    }
}
