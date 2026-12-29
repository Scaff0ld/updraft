use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};

use crate::cli::Cmd;
use crate::{
    fetch,
    index::{self},
    lockfile, manifest, platform, resolver, store,
};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Fetch {
        path,
        target: _,
        manifest_path,
    } = command
    else {
        unreachable!("`Fetch` is dispatched by its own variant")
    };

    let start = manifest_path.or(path).unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let offline = globals.offline || globals.frozen;
    let locked = globals.locked || globals.frozen;
    let lock_path = workspace.root.join(lockfile::FILE_NAME);
    let previous = lockfile_or_check(&lock_path, locked)?;
    crate::sources::apply_config(
        &crate::config::load(&workspace.root).unwrap_or_default(),
        &workspace.root,
    );
    let index = index::open(offline)?;
    let store = store::Store::open()?;
    let git = Arc::new(fetch::GitFetcher::new(
        store.clone(),
        offline,
        reporter.clone(),
    ));
    let options = resolver::ResolveOptions::new(platform::Platform::host()?).with_git(git);
    let resolved = resolver::resolve(&workspace, &index, previous.as_ref(), &options)?;
    if !locked {
        let next = lockfile::Lockfile::from_resolve(&resolved);
        if previous.is_none() {
            next.save(&lock_path)?;
        }
    }
    let fetcher = fetch::Fetcher::new(store, offline, &resolved, reporter.clone());
    fetcher.ensure_sources(&resolved)?;
    reporter.info(&format!("{} packages ready", resolved.nodes.len()));

    Ok(())
}

#[allow(non_snake_case)]
pub(crate) fn lockfile_or_check(
    lock_path: &Path,
    locked: bool,
) -> Result<Option<lockfile::Lockfile>> {
    let previous = lockfile::Lockfile::load(lock_path)?;
    if locked && previous.is_none() {
        bail!(
            "cannot update the lock file because `--locked` was passed and `{}` does not exist",
            display(lock_path)
        );
    }
    Ok(previous)
}
