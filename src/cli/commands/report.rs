use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

use crate::cli::{Cmd, ReportSubcmd};
use crate::{config, future_incompat, lockfile, manifest, sessions, store};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let Cmd::Report { sub, path } = command else {
        unreachable!("`Report` is dispatched by its own variant")
    };

    if let Some(sub) = sub {
        run_sub(cx, sub)?;
    } else {
        let start = path.unwrap_or_else(|| PathBuf::from("."));
        let workspace = manifest::load_workspace(&start)?;
        let lock = lockfile::Lockfile::load(&workspace.root.join(lockfile::FILE_NAME))?;
        let cache = store::Store::open()?.cache_root();
        let entries = fs::read_dir(&cache)
            .map(|entries| entries.count())
            .unwrap_or(0);
        println!(
            "{}",
            serde_json::json!({
                "workspace": display(&workspace.root),
                "packages": workspace.packages.len(),
                "locked": lock.map(|lock| lock.packages.len()).unwrap_or(0),
                "cache_entries": entries,
            })
        );
    }

    Ok(())
}

/// `<target>/updraft`, where reports and sessions live.
fn updraft_dir(manifest_path: Option<PathBuf>) -> Result<(PathBuf, PathBuf)> {
    let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = loaded
        .build
        .target_dir
        .map(|dir| {
            if dir.is_absolute() {
                dir
            } else {
                workspace.root.join(dir)
            }
        })
        .unwrap_or_else(|| workspace.root.join("target"));
    Ok((workspace.root, target_root.join("updraft")))
}

fn parse_id(id: Option<String>) -> Result<Option<u32>> {
    id.map(|raw| {
        raw.parse::<u32>()
            .map_err(|_| anyhow::anyhow!("invalid value `{raw}` for `--id`: expected a number"))
    })
    .transpose()
}

fn run_sub(cx: &Cx, sub: ReportSubcmd) -> Result<()> {
    match sub {
        ReportSubcmd::FutureIncompatibilities { id, package } => {
            let (_, dir) = updraft_dir(None)?;
            let reports = future_incompat::OnDiskReports::load(&dir)?;
            let id = match parse_id(id)? {
                Some(id) => id,
                None => reports
                    .last_id()
                    .ok_or_else(|| anyhow::anyhow!("no reports are currently available"))?,
            };
            let text = reports.get_report(id, package.as_deref())?;
            println!("{}", future_incompat::REPORT_PREAMBLE);
            print!("{text}");
            if !text.ends_with('\n') {
                println!();
            }
            Ok(())
        }
        ReportSubcmd::Sessions {
            limit,
            manifest_path,
        } => {
            let (root, dir) = updraft_dir(manifest_path)?;
            let ids = sessions::list_ids(&dir);
            if ids.is_empty() {
                bail!(
                    "no sessions found for workspace at `{}`\nnote: run a build command to generate session logs",
                    root.display()
                );
            }
            let limit = limit.min(usize::MAX as u64) as usize;
            eprintln!(
                "Session IDs for `{}` (most recent first):\n",
                root.display()
            );
            for id in ids.iter().take(limit) {
                eprintln!(" - {id}");
            }
            if ids.len() > limit {
                eprintln!("\n... and more (use --limit N to see more)");
            }
            Ok(())
        }
        ReportSubcmd::Timings {
            open,
            id,
            manifest_path,
        } => {
            let (root, dir) = updraft_dir(manifest_path)?;
            let session = pick_session(&dir, &root, id.as_deref(), |s| s.timing_report.is_some())?;
            let Some(path) = session.timing_report.clone().filter(|p| p.is_file()) else {
                bail!(
                    "session `{}` has no timing report; run the build with `--timings`",
                    session.id
                );
            };
            println!("{}", super::display(&path));
            if open {
                let loaded = config::load(&root).unwrap_or_default();
                super::doc::open_docs(&path, &loaded, &cx.reporter)?;
            }
            Ok(())
        }
        ReportSubcmd::Rebuilds { id, manifest_path } => {
            let (root, dir) = updraft_dir(manifest_path)?;
            let session = pick_session(&dir, &root, id.as_deref(), |_| true)?;
            println!(
                "Session {} ({}, profile {}): {} of {} units rebuilt, {} reused from the cache",
                session.id,
                session.phase,
                session.profile,
                session.rebuilt.len(),
                session.units,
                session.cache_hits
            );
            for unit in &session.rebuilt {
                println!(" - {unit}");
            }
            Ok(())
        }
    }
}

fn pick_session(
    dir: &Path,
    root: &Path,
    id: Option<&str>,
    accept: impl Fn(&sessions::Session) -> bool,
) -> Result<sessions::Session> {
    if let Some(id) = id {
        return sessions::load(dir, id);
    }
    for candidate in sessions::list_ids(dir) {
        if let Ok(session) = sessions::load(dir, &candidate)
            && accept(&session)
        {
            return Ok(session);
        }
    }
    bail!(
        "no matching sessions found for workspace at `{}`\nnote: run a build command to generate session logs",
        root.display()
    )
}
