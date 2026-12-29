//! HTTP client for the sparse index with local cache and `If-None-Match`.
//!
//! `https://index.crates.io/se/rd/serde` is stored in
//! `~/.updraft/index/crates.io/` along with its ETag, so `--offline` works
//! after the first resolve.

use std::{
    env, fs,
    fs::File,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, anyhow};

use super::{IndexProvider, IndexVersion, parse_versions};

/// How long a cached index entry is considered fresh without revalidation.
/// Override with `UPDRAFT_INDEX_MAX_AGE` (seconds); `0` is always revalidate.
const DEFAULT_MAX_AGE: Duration = Duration::from_secs(300);
const MAX_MAX_AGE: Duration = Duration::from_secs(86_400);

pub struct SparseIndex {
    root: PathBuf,
    base_url: String,
    offline: bool,
    agent: ureq::Agent,
    max_age: Duration,
}

impl SparseIndex {
    pub fn open(offline: bool) -> Result<Self> {
        let base_url =
            env::var("UPDRAFT_INDEX_URL").unwrap_or_else(|_| "https://index.crates.io".into());
        Self::for_url(&base_url, offline)
    }

    /// A sparse index for an arbitrary registry (`sparse+` prefix optional).
    pub fn for_url(base_url: &str, offline: bool) -> Result<Self> {
        let home = env::var_os("UPDRAFT_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
            .or_else(|| env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let base_url = base_url.trim_start_matches("sparse+").to_owned();
        let mut hasher = blake3::Hasher::new();
        hasher.update(base_url.as_bytes());
        let namespace = if base_url == "https://index.crates.io" {
            "crates.io".to_owned()
        } else {
            hasher.finalize().to_hex().to_string()[..16].to_owned()
        };
        Ok(Self::with_root(
            home.join(".updraft").join("index").join(namespace),
            base_url,
            offline,
        ))
    }

    pub fn with_root(root: PathBuf, base_url: String, offline: bool) -> Self {
        let agent = crate::net::agent(Duration::from_secs(30));
        let max_age = env::var("UPDRAFT_INDEX_MAX_AGE")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .map(|secs| Duration::from_secs(secs.min(MAX_MAX_AGE.as_secs())))
            .unwrap_or(DEFAULT_MAX_AGE);
        Self {
            root,
            base_url,
            offline,
            agent,
            max_age,
        }
    }

    pub fn cache_path(&self, name: &str) -> PathBuf {
        self.root.join(relative_path(name))
    }

    /// The server may advertise a freshness lifetime; honour it, but never
    /// keep an entry longer than the configured ceiling.
    fn max_age_for(&self, path: &Path) -> Duration {
        let advertised = fs::read_to_string(path.with_extension("maxage"))
            .ok()
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(|secs| Duration::from_secs(secs.min(MAX_MAX_AGE.as_secs())));
        advertised
            .map(|age| age.min(self.max_age))
            .unwrap_or(self.max_age)
    }
}

fn cache_is_fresh(path: &Path, max_age: Duration) -> bool {
    let Ok(modified) = fs::metadata(path).and_then(|meta| meta.modified()) else {
        return false;
    };
    modified.elapsed().map(|age| age < max_age).unwrap_or(false)
}

fn header_max_age(header: Option<&str>) -> Option<Duration> {
    for directive in header?.split(',') {
        if let Some(value) = directive.trim().strip_prefix("max-age=")
            && let Ok(secs) = value.trim().parse::<u64>()
        {
            return Some(Duration::from_secs(secs.min(MAX_MAX_AGE.as_secs())));
        }
    }
    None
}

/// A revalidation does not rewrite the file on disk; advance its mtime
/// so the next command can keep using it without another request.
fn touch(path: &Path) {
    if let Ok(file) = File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

impl IndexProvider for SparseIndex {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        let path = self.cache_path(name);
        let etag_path = path.with_extension("etag");
        let cached = fs::read_to_string(&path)
            .ok()
            .filter(|text| !text.trim().is_empty());

        if self.offline {
            let text = cached.ok_or_else(|| {
                anyhow!("offline and no cached entry for `{name}` (hint: cargo fetch)")
            })?;
            return parse_versions(&text, name);
        }

        // Fresh cache: no HTTP round-trip at all. This is the same tradeoff
        // cargo makes with HTTP caching — a short window where a newly
        // published version is not seen yet.
        if let Some(text) = cached.as_ref()
            && cache_is_fresh(&path, self.max_age_for(&path))
        {
            return parse_versions(text, name);
        }

        let relative = relative_path(name);
        let url = format!("{}/{}", self.base_url.trim_end_matches('/'), relative);
        let mut request = self.agent.get(&url);
        if cached.is_some()
            && let Ok(etag) = fs::read_to_string(&etag_path)
        {
            request = request.set("If-None-Match", etag.trim());
        }

        let text = match request.call() {
            Ok(response) if response.status() == 304 => {
                touch(&path);
                cached
                    .clone()
                    .ok_or_else(|| anyhow!("server returned 304 with no cache for `{name}`"))?
            }
            Ok(response) => {
                let etag = response.header("ETag").map(str::to_owned);
                let advertised = header_max_age(response.header("Cache-Control"));
                let body = response
                    .into_string()
                    .with_context(|| format!("reading index for `{name}`"))?;
                if body.trim().is_empty() {
                    return match cached {
                        Some(previous) => parse_versions(&previous, name),
                        None => Err(anyhow!("empty index for `{name}`")),
                    };
                }
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                write_atomic(&path, body.as_bytes())?;
                if let Some(etag) = etag {
                    fs::write(&etag_path, etag)?;
                }
                if let Some(age) = advertised {
                    let _ = fs::write(path.with_extension("maxage"), age.as_secs().to_string());
                }
                body
            }
            Err(ureq::Error::Status(304, _)) => {
                touch(&path);
                cached
                    .clone()
                    .ok_or_else(|| anyhow!("server returned 304 with no cache for `{name}`"))?
            }
            Err(error) => {
                if let Some(body) = cached.clone() {
                    body
                } else {
                    return Err(anyhow!("fetch of `{name}` failed: {error}"));
                }
            }
        };

        parse_versions(&text, name)
    }
}

fn relative_path(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match name.len() {
        0 => "0/".into(),
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{}", &name[..1], name),
        _ => format!("{}/{}/{}", &name[..2], &name[2..4], name),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) if path.exists() => {
            let _ = fs::remove_file(&tmp);
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_paths() {
        assert_eq!(relative_path("a"), "1/a");
        assert_eq!(relative_path("ab"), "2/ab");
        assert_eq!(relative_path("abc"), "3/a/abc");
        assert_eq!(relative_path("serde"), "se/rd/serde");
        assert_eq!(relative_path("ANYHOW"), "an/yh/anyhow");
    }

    #[test]
    fn freshness_uses_the_file_mtime() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!("updraft-ttl-{nanos}"));
        fs::write(&path, "{}").unwrap();
        assert!(cache_is_fresh(&path, Duration::from_secs(60)));

        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        assert!(!cache_is_fresh(&path, Duration::from_secs(60)));
        assert!(cache_is_fresh(&path, Duration::from_secs(300)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn parses_cache_control_max_age() {
        assert_eq!(
            header_max_age(Some("public, max-age=120")),
            Some(Duration::from_secs(120))
        );
        assert_eq!(header_max_age(Some("no-cache")), None);
        assert_eq!(header_max_age(None), None);
    }
}
