//! Remote artifact cache.
//!
//! `UPDRAFT_REMOTE_CACHE` points to a shared directory.
//! Blobs and entries are copied as-is; the format is the same as
//! the local cache, so no conversion is needed.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result};
use rayon::prelude::*;

use crate::store::Store;

static REMOTE_IO: Mutex<()> = Mutex::new(());
static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn root() -> Option<std::path::PathBuf> {
    env::var_os("UPDRAFT_REMOTE_CACHE").map(std::path::PathBuf::from)
}

pub fn enabled() -> bool {
    root().is_some()
}

fn blobs_root(remote: &Path) -> std::path::PathBuf {
    remote.join("blobs")
}

fn entry_root(remote: &Path, fingerprint: &str) -> PathBuf {
    remote.join("entries").join(fingerprint)
}

fn temp_path(dest: &Path) -> PathBuf {
    dest.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed)
    ))
}

/// A reader never observes a partially copied blob or index.
fn copy_atomic(source: &Path, dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(dest);
    fs::copy(source, &tmp)
        .with_context(|| format!("copying {} to {}", source.display(), dest.display()))?;
    match fs::rename(&tmp, dest) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error.into())
        }
    }
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(dest);
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, dest) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error.into())
        }
    }
}

pub fn push(store: &Store, fingerprint: &str, cache_dir: &Path) -> Result<()> {
    let _guard = REMOTE_IO.lock().unwrap();
    match root() {
        Some(remote) => push_to(&remote, store, fingerprint, cache_dir),
        None => Ok(()),
    }
}

/// Publishes an entry that was already in the local cache. Cheap no-op when
/// the remote copy exists, so warm builds also seed shared CI caches.
pub fn publish_if_absent(store: &Store, fingerprint: &str, cache_dir: &Path) -> Result<()> {
    let Some(remote) = root() else { return Ok(()) };
    if entry_root(&remote, fingerprint)
        .join("index.json")
        .is_file()
    {
        return Ok(());
    }
    let _guard = REMOTE_IO.lock().unwrap();
    push_to(&remote, store, fingerprint, cache_dir)
}

pub fn push_to(remote: &Path, store: &Store, fingerprint: &str, cache_dir: &Path) -> Result<()> {
    let index_path = cache_dir.join("index.json");
    let text = fs::read_to_string(&index_path)?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let destination = entry_root(remote, fingerprint);
    if destination.join("index.json").is_file() {
        return Ok(());
    }
    fs::create_dir_all(&destination)?;
    fs::create_dir_all(blobs_root(remote))?;
    write_atomic(&destination.join("index.json"), text.as_bytes())?;
    if let Some(artifacts) = json.get("artifacts").and_then(|value| value.as_array()) {
        for artifact in artifacts {
            if let Some(hash) = artifact.get("hash").and_then(|value| value.as_str()) {
                let source = store.blob_path(&crate::store::Hash(hash.to_owned()));
                let target = blobs_root(remote).join(hash);
                if source.is_file() && !target.exists() {
                    copy_atomic(&source, &target)
                        .with_context(|| format!("publishing blob {hash} to the remote cache"))?;
                }
            }
        }
    }
    let output = cache_dir.join("build-output.json");
    if output.is_file() {
        copy_atomic(&output, &destination.join("build-output.json"))?;
    }
    Ok(())
}

/// `true` if the remote entry existed and was brought into the local cache.
pub fn pull(store: &Store, fingerprint: &str, cache_dir: &Path) -> Result<bool> {
    if cache_dir.join("index.json").is_file() {
        return Ok(false);
    }
    let _guard = REMOTE_IO.lock().unwrap();
    match root() {
        Some(remote) => pull_from(&remote, store, fingerprint, cache_dir),
        None => Ok(false),
    }
}

pub fn pull_from(
    remote: &Path,
    store: &Store,
    fingerprint: &str,
    cache_dir: &Path,
) -> Result<bool> {
    let source = entry_root(remote, fingerprint).join("index.json");
    if !source.is_file() {
        return Ok(false);
    }
    let text = fs::read_to_string(&source)?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    fs::create_dir_all(cache_dir)?;
    write_atomic(&cache_dir.join("index.json"), text.as_bytes())?;
    if let Some(artifacts) = json.get("artifacts").and_then(|value| value.as_array()) {
        for artifact in artifacts {
            let Some(hash) = artifact.get("hash").and_then(|value| value.as_str()) else {
                continue;
            };
            let from = blobs_root(remote).join(hash);
            let target = store.blob_path(&crate::store::Hash(hash.to_owned()));
            if from.is_file() && !target.exists() {
                copy_atomic(&from, &target)?;
            }
        }
    }
    let output = entry_root(remote, fingerprint).join("build-output.json");
    if output.is_file() {
        copy_atomic(&output, &cache_dir.join("build-output.json"))?;
    }
    Ok(true)
}

/// Raw `build-output.json` of a remote entry. Used during the prefetch pass,
/// before the entry has been copied locally, to compute dependent fingerprints.
pub fn read_output(fingerprint: &str) -> Option<String> {
    let remote = root()?;
    fs::read_to_string(entry_root(&remote, fingerprint).join("build-output.json")).ok()
}

/// Brings every available remote entry into the local cache, in parallel.
/// Returns the number of entries that were missing locally.
pub fn prefetch(store: &Store, fingerprints: &[String]) -> usize {
    let Some(remote) = root() else { return 0 };
    fingerprints
        .par_iter()
        .filter(|fingerprint| !store.cache_dir(fingerprint).join("index.json").is_file())
        .filter(|fingerprint| {
            entry_root(&remote, fingerprint)
                .join("index.json")
                .is_file()
        })
        .map(|fingerprint| {
            pull_from(&remote, store, fingerprint, &store.cache_dir(fingerprint)).unwrap_or(false)
        })
        .filter(|pulled| *pulled)
        .count()
}
