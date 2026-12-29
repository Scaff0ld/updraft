//! Global content-addressable store.
//!
//! A single blob per content, shared by all workspaces via hardlinks.
//! `UPDRAFT_HOME` allows changing the root; by default `~/.updraft` is used.

use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

use anyhow::{Context, Result};

use crate::cache_version;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hash(pub String);

impl std::fmt::Display for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct GcReport {
    pub blobs_removed: usize,
    pub bytes_reclaimed: u64,
    pub cache_entries_removed: usize,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open() -> Result<Self> {
        let root = env::var_os("UPDRAFT_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
            .or_else(|| env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".updraft");
        let store = Self {
            root: root.join("store").join(cache_version::STORE_DIR),
        };
        fs::create_dir_all(store.root.join("tmp"))?;
        Ok(store)
    }

    pub fn with_root(root: PathBuf) -> Result<Self> {
        let store = Self {
            root: root.join("store").join(cache_version::STORE_DIR),
        };
        fs::create_dir_all(store.root.join("tmp"))?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory where sources of registry crates are unpacked.
    pub fn src_dir(&self, name: &str, version: &str) -> PathBuf {
        self.root.join("src").join(format!("{name}-{version}"))
    }

    /// Artifact cache, indexed by fingerprint.
    pub fn cache_dir(&self, fingerprint: &str) -> PathBuf {
        self.root
            .parent()
            .and_then(|store| store.parent())
            .unwrap_or(&self.root)
            .join("cache")
            .join(cache_version::CACHE_DIR)
            .join(fingerprint)
    }

    pub fn cache_root(&self) -> PathBuf {
        self.root
            .parent()
            .and_then(|store| store.parent())
            .unwrap_or(&self.root)
            .join("cache")
            .join(cache_version::CACHE_DIR)
    }

    /// Marks an unpacked source with the hash of the blob it came from.
    pub fn record_source(&self, dir: &Path, hash: &Hash) -> Result<()> {
        fs::write(dir.join(".updraft-source"), &hash.0)?;
        Ok(())
    }

    /// Removes blobs and cache entries that are no longer referenced by anything.
    pub fn gc(&self) -> Result<GcReport> {
        use std::collections::HashSet;

        let mut referenced: HashSet<String> = HashSet::new();
        let mut report = GcReport::default();

        let cache_root = self.cache_root();
        if cache_root.is_dir() {
            for entry in fs::read_dir(&cache_root)? {
                let path = entry?.path();
                if !path.is_dir() {
                    continue;
                }
                let index = path.join("index.json");
                match fs::read_to_string(&index)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                {
                    Some(json) => {
                        if let Some(artifacts) = json.get("artifacts").and_then(|v| v.as_array()) {
                            for artifact in artifacts {
                                if let Some(hash) = artifact.get("hash").and_then(|v| v.as_str()) {
                                    referenced.insert(hash.to_owned());
                                }
                            }
                        }
                    }
                    None => {
                        let _ = fs::remove_dir_all(&path);
                        report.cache_entries_removed += 1;
                    }
                }
            }
        }

        let src_root = self.root.join("src");
        if src_root.is_dir() {
            for entry in fs::read_dir(&src_root)? {
                let marker = entry?.path().join(".updraft-source");
                if let Ok(hash) = fs::read_to_string(marker) {
                    referenced.insert(hash.trim().to_owned());
                }
            }
        }

        let blobs_root = self.root.join("blobs");
        if blobs_root.is_dir() {
            for prefix in fs::read_dir(&blobs_root)? {
                let prefix = prefix?;
                let prefix_name = prefix.file_name().to_string_lossy().into_owned();
                for blob in fs::read_dir(prefix.path())? {
                    let blob = blob?;
                    let hash = format!("{}{}", prefix_name, blob.file_name().to_string_lossy());
                    if !referenced.contains(&hash) {
                        report.bytes_reclaimed += blob.metadata()?.len();
                        fs::remove_file(blob.path())?;
                        report.blobs_removed += 1;
                    }
                }
            }
        }
        Ok(report)
    }

    pub fn blob_path(&self, hash: &Hash) -> PathBuf {
        let (prefix, rest) = split_hash(&hash.0);
        self.root.join("blobs").join(prefix).join(rest)
    }

    pub fn put_bytes(&self, bytes: &[u8]) -> Result<Hash> {
        let digest = blake3::hash(bytes).to_hex().to_string();
        let hash = Hash(digest);
        let dest = self.blob_path(&hash);
        if dest.exists() {
            return Ok(hash);
        }
        fs::create_dir_all(dest.parent().unwrap())?;

        let tmp = self.root.join("tmp").join(format!(
            "{}-{}-{}",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed),
            hash.0
        ));
        fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
        match fs::rename(&tmp, &dest) {
            Ok(()) => Ok(hash),
            Err(_) if dest.exists() => {
                let _ = fs::remove_file(&tmp);
                Ok(hash)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn put_file(&self, path: &Path) -> Result<Hash> {
        let mut source =
            fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;

        let tmp = self.root.join("tmp").join(format!(
            "{}-{}-ingest",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(tmp.parent().unwrap())?;

        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; 256 * 1024];
        {
            let mut destination =
                fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
            loop {
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                destination.write_all(&buffer[..read])?;
            }
        }

        let hash = Hash(hasher.finalize().to_hex().to_string());
        let dest = self.blob_path(&hash);
        if dest.exists() {
            let _ = fs::remove_file(&tmp);
            return Ok(hash);
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        match fs::rename(&tmp, &dest) {
            Ok(()) => Ok(hash),
            Err(_) if dest.exists() => {
                let _ = fs::remove_file(&tmp);
                Ok(hash)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn ingest(&self, path: &Path) -> Result<Hash> {
        let mut source =
            fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0u8; 256 * 1024];
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        let hash = Hash(hasher.finalize().to_hex().to_string());
        let dest = self.blob_path(&hash);
        if dest.exists() {
            return Ok(hash);
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        match fs::hard_link(path, &dest) {
            Ok(()) => Ok(hash),
            Err(_) => {
                let tmp = self.root.join("tmp").join(format!(
                    "{}-{}-ingest",
                    std::process::id(),
                    NEXT_TMP.fetch_add(1, Ordering::Relaxed)
                ));
                fs::create_dir_all(tmp.parent().unwrap())?;
                let mut input = fs::File::open(path)?;
                let mut output = fs::File::create(&tmp)?;
                io::copy(&mut input, &mut output)?;
                drop(output);
                match fs::rename(&tmp, &dest) {
                    Ok(()) => Ok(hash),
                    Err(_) if dest.exists() => {
                        let _ = fs::remove_file(&tmp);
                        Ok(hash)
                    }
                    Err(error) => Err(error.into()),
                }
            }
        }
    }

    /// Links a blob to `dest`. If the filesystem does not support hardlinks, copies it.
    pub fn link(&self, hash: &Hash, dest: &Path) -> Result<()> {
        let src = self.blob_path(hash);
        if !src.is_file() {
            anyhow::bail!("nonexistent blob: {hash}");
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        if dest.exists() {
            fs::remove_file(dest)?;
        }
        match fs::hard_link(&src, dest) {
            Ok(()) => Ok(()),
            Err(hard_link_err) => fs::copy(&src, dest)
                .map(|_| ())
                .with_context(|| hard_link_err.to_string()),
        }
    }

    pub fn verify(&self, hash: &Hash) -> Result<bool> {
        let bytes = fs::read(self.blob_path(hash))?;
        Ok(Hash(blake3::hash(&bytes).to_hex().to_string()) == *hash)
    }
}

fn split_hash(hash: &str) -> (&str, &str) {
    (&hash[..2], &hash[2..])
}

/// Safe hardlink across volumes: tries a link, then reflink/copy.
pub fn link_or_copy(src: &Path, dest: &Path) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        fs::remove_file(dest)?;
    }
    match fs::hard_link(src, dest) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(src, dest).map(|_| ()),
    }
}
