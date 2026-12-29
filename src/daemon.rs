//! Optional resolution daemon.
//!
//! Keeps the `Resolve` in memory across invocations, so that `updraft build`
//! does not have to resolve the graph again. If the daemon is not running, the
//! client falls back to local resolution.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, anyhow};

use crate::{
    fetch::GitFetcher,
    fingerprint::FingerprintBuilder,
    index::SparseIndex,
    lockfile, manifest, platform,
    report::{Reporter, Verbosity},
    resolver::{self, Resolve, ResolveOptions, ResolvedNode},
    store::Store,
};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct WireResolve {
    root: crate::resolver::PackageId,
    nodes: Vec<ResolvedNode>,
}

impl From<&Resolve> for WireResolve {
    fn from(value: &Resolve) -> Self {
        Self {
            root: value.root.clone(),
            nodes: value.nodes.values().cloned().collect(),
        }
    }
}

impl From<WireResolve> for Resolve {
    fn from(value: WireResolve) -> Self {
        Self {
            root: value.root,
            nodes: value
                .nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
        }
    }
}

pub fn port_file() -> PathBuf {
    let home = env::var_os("UPDRAFT_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".updraft").join("daemon.port")
}

pub fn serve() -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let file = port_file();
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&file, port.to_string())?;
    println!("updraft daemon listening on 127.0.0.1:{port}");

    let mut cache: BTreeMap<PathBuf, (String, Resolve)> = BTreeMap::new();
    for connection in listener.incoming() {
        let mut stream = match connection {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        let request = BufReader::new(&stream)
            .lines()
            .next()
            .transpose()?
            .unwrap_or_default();
        let request = request.trim();
        if request == "STOP" {
            let _ = stream.write_all(b"OK\n");
            break;
        }
        if request == "PING" {
            let _ = stream.write_all(b"PONG\n");
            continue;
        }
        let Some(path) = request.strip_prefix("RESOLVE ") else {
            let _ = stream.write_all(b"ERR unknown command\n");
            continue;
        };
        let workspace = match manifest::load_workspace(Path::new(path)) {
            Ok(workspace) => workspace,
            Err(error) => {
                let _ = writeln!(stream, "ERR {error}");
                continue;
            }
        };
        let signature = workspace_signature(&workspace.root).unwrap_or_default();
        let resolved = match cache.get(&workspace.root) {
            Some((cached_signature, resolve)) if *cached_signature == signature => resolve.clone(),
            _ => {
                let lock = lockfile::Lockfile::load(&workspace.root.join(lockfile::FILE_NAME))?;
                let index = SparseIndex::open(false)?;
                let git = Arc::new(GitFetcher::new(
                    Store::open()?,
                    false,
                    Reporter::new(Verbosity::Quiet),
                ));
                let options = ResolveOptions::new(platform::Platform::host()?).with_git(git);
                let resolve = resolver::resolve(&workspace, &index, lock.as_ref(), &options)?;
                cache.insert(workspace.root.clone(), (signature, resolve.clone()));
                resolve
            }
        };
        let payload = serde_json::to_vec(&WireResolve::from(&resolved))?;
        let _ = writeln!(stream, "OK {}", payload.len());
        let _ = stream.write_all(&payload);
        let _ = stream.flush();
    }
    let _ = fs::remove_file(&file);
    Ok(())
}

fn workspace_signature(root: &Path) -> Result<String> {
    let mut builder = FingerprintBuilder::new();
    let mut manifests = Vec::new();
    collect_manifests(root, &mut manifests)?;
    manifests.sort();
    for path in manifests {
        builder.path(&path, root);
        let metadata = fs::metadata(&path)?;
        builder.bytes(
            metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string()
                .as_bytes(),
        );
    }
    builder.str(&fs::read_to_string(root.join(lockfile::FILE_NAME)).unwrap_or_default());
    Ok(builder.finish().hex)
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name == "target" || name == ".git" || name.starts_with('.') {
                continue;
            }
            collect_manifests(&path, out)?;
        } else if path.file_name().and_then(|name| name.to_str()) == Some("Cargo.toml") {
            out.push(path);
        }
    }
    Ok(())
}

/// Attempts to resolve via the daemon. `None` means "it was not available".
pub fn resolve_via_daemon(path: &Path) -> Option<Resolve> {
    let port: u16 = fs::read_to_string(port_file()).ok()?.trim().parse().ok()?;
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = writeln!(stream, "RESOLVE {}", path.display());
    let mut response = String::new();
    BufReader::new(&stream).read_line(&mut response).ok()?;
    let mut parts = response.split_whitespace();
    if parts.next() != Some("OK") {
        return None;
    }
    let length: usize = parts.next()?.parse().ok()?;
    let mut buffer = vec![0u8; length];
    std::io::Read::read_exact(&mut stream, &mut buffer).ok()?;
    let wire: WireResolve = serde_json::from_slice(&buffer).ok()?;
    Some(wire.into())
}

pub fn stop() -> Result<()> {
    let port: u16 = fs::read_to_string(port_file())?
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid daemon port"))?;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    let _ = writeln!(stream, "STOP");
    Ok(())
}
