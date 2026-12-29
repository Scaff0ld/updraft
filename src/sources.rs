//! Source replacement (`[source.*] replace-with = "..."`) and the temporary
//! overlay used while verifying freshly packaged crates.
//!
//! State is shared through environment variables, like the rest of the
//! source configuration (`UPDRAFT_SOURCE_*`).

use std::{
    env,
    path::{Path, PathBuf},
};

use crate::config::Config;

/// Directory holding the vendored packages (`updraft vendor` output).
pub const DIRECTORY: &str = "UPDRAFT_SOURCE_DIRECTORY";
/// Newline separated list of replaced sources: `crates-io`, `git:<url>`.
/// When unset together with [`DIRECTORY`], everything is considered replaced.
pub const REPLACED: &str = "UPDRAFT_SOURCE_REPLACED";
/// Directory with extra packages layered over the real registry.
pub const OVERLAY: &str = "UPDRAFT_OVERLAY_DIRECTORY";

const OTHER_SOURCE_VARS: [&str; 4] = [
    "UPDRAFT_SOURCE_LOCAL_REGISTRY",
    "UPDRAFT_SOURCE_GIT",
    "UPDRAFT_SOURCE_GIT_REV",
    OVERLAY,
];

pub fn directory() -> Option<PathBuf> {
    env::var_os(DIRECTORY).map(PathBuf::from)
}

pub fn overlay() -> Option<PathBuf> {
    env::var_os(OVERLAY).map(PathBuf::from)
}

fn replaced() -> Option<Vec<String>> {
    env::var(REPLACED)
        .ok()
        .map(|value| value.lines().map(str::to_owned).collect())
}

/// `true` when crates.io packages must come from [`directory`].
pub fn replaces_crates_io() -> bool {
    directory().is_some() && replaced().is_none_or(|list| list.iter().any(|key| key == "crates-io"))
}

/// `true` when the git source `url` must come from [`directory`].
pub fn replaces_git(url: &str) -> bool {
    directory().is_some()
        && replaced().is_none_or(|list| list.iter().any(|key| key == &format!("git:{url}")))
}

/// Applies the `[source.*]` replacements of the configuration, without
/// overriding variables the user already set.
pub fn apply_config(config: &Config, root: &Path) {
    if env::var_os(DIRECTORY).is_some() {
        return;
    }
    let mut keys: Vec<String> = Vec::new();
    let mut directory: Option<PathBuf> = None;
    for (name, source) in config.source.iter() {
        let Some(target) = source
            .replace_with
            .as_deref()
            .and_then(|target| config.source.get(target))
        else {
            continue;
        };
        let Some(dir) = &target.directory else {
            continue;
        };
        let key = if name == "crates-io" {
            "crates-io".to_owned()
        } else if let Some(url) = &source.git {
            format!("git:{url}")
        } else {
            continue;
        };
        keys.push(key);
        if directory.is_none() {
            directory = Some(if dir.is_absolute() {
                dir.clone()
            } else {
                root.join(dir)
            });
        }
    }
    if let Some(directory) = directory {
        unsafe {
            env::set_var(DIRECTORY, directory);
            env::set_var(REPLACED, keys.join("\n"));
        }
    }
}

/// Forgets every source replacement (used by `vendor` to reach the originals).
pub fn clear() {
    for key in [DIRECTORY, REPLACED].into_iter().chain(OTHER_SOURCE_VARS) {
        unsafe { env::remove_var(key) };
    }
}

/// Sets [`OVERLAY`] for as long as the guard lives.
pub struct OverlayGuard {
    previous: Option<std::ffi::OsString>,
}

impl OverlayGuard {
    pub fn set(dir: &Path) -> Self {
        let previous = env::var_os(OVERLAY);
        unsafe { env::set_var(OVERLAY, dir) };
        Self { previous }
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => unsafe { env::set_var(OVERLAY, value) },
            None => unsafe { env::remove_var(OVERLAY) },
        }
    }
}
