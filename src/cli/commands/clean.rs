use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

use crate::cli::{CleanSubcmd, Cmd};
use crate::report::Reporter;
use crate::{config, lockfile, manifest};

use super::Cx;
use super::gc::run_gc;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Clean {
        sub,
        path,
        release,
        profile,
        target_dir,
        package,
        workspace: clean_workspace,
        doc,
        target,
        dry_run,
        manifest_path,
    } = command
    else {
        unreachable!("`Clean` is dispatched by its own variant")
    };

    if let Some(CleanSubcmd::Gc { dry_run }) = sub {
        run_gc(dry_run, reporter)?;
        return Ok(());
    }
    let start = manifest_path.or(path).unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = target_dir
        .or(loaded.build.target_dir)
        .unwrap_or_else(|| workspace.root.join("target"));
    let to_remove = if doc {
        target_root.join("updraft").join("doc")
    } else {
        let profile_name =
            profile.unwrap_or_else(|| if release { "release" } else { "debug" }.into());
        let base = target_root.join("updraft");
        match target {
            Some(triple) => base.join(triple).join(profile_name),
            None => base.join(profile_name),
        }
    };
    if !package.is_empty() || clean_workspace {
        if doc {
            bail!("`--doc` cannot be combined with `--package` or `--workspace`");
        }
        let mut specs = package.clone();
        if clean_workspace {
            specs.extend(workspace.packages.iter().map(|p| p.name.clone()));
        }
        let lock_path = loaded
            .resolver
            .lockfile_path
            .clone()
            .map(|p| {
                if p.is_absolute() {
                    p
                } else {
                    workspace.root.join(p)
                }
            })
            .unwrap_or_else(|| workspace.root.join(lockfile::FILE_NAME));
        let lock = lockfile::Lockfile::load(&lock_path).ok().flatten();
        clean_packages(
            &to_remove,
            &specs,
            &workspace,
            lock.as_ref(),
            dry_run,
            reporter,
        )?;
    } else if to_remove.exists() {
        if dry_run {
            reporter.info(&format!("would remove {}", display(&to_remove)));
        } else {
            std::fs::remove_dir_all(&to_remove)?;
            reporter.info(&format!("cleaned {}", display(&to_remove)));
        }
    }

    Ok(())
}

/// `true` when `file` (inside `deps/`) was produced for crate `crate_name`:
/// `lib<crate>-<hash>.<ext>` or `<crate>-<hash>[.<ext>]`, hash = 12 hex chars.
pub(crate) fn deps_file_belongs(file: &str, crate_name: &str) -> bool {
    let stem = file.strip_prefix("lib").unwrap_or(file);
    for candidate in [file, stem] {
        if let Some(rest) = candidate
            .strip_prefix(crate_name)
            .and_then(|rest| rest.strip_prefix('-'))
        {
            let hash: String = rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            let after = &rest[hash.len()..];
            if hash.len() == 12 && (after.is_empty() || after.starts_with('.')) {
                return true;
            }
        }
    }
    false
}

/// `clean -p` / `clean --workspace`: remove only the artifacts of the given
/// packages from one profile directory. The global content store is untouched.
pub(crate) fn clean_packages(
    profile_dir: &Path,
    specs: &[String],
    workspace: &manifest::Workspace,
    lock: Option<&lockfile::Lockfile>,
    dry_run: bool,
    reporter: &Reporter,
) -> Result<()> {
    let mut removed = 0usize;
    let mut seen = BTreeSet::new();
    for spec in specs {
        let name = spec.split(['@', ':']).next().unwrap_or(spec);
        if !seen.insert(name.to_owned()) {
            continue;
        }
        let member = workspace.packages.iter().find(|p| p.name == name);
        let in_lock = lock
            .map(|l| l.packages.values().any(|p| p.name == name))
            .unwrap_or(false);
        if member.is_none() && !in_lock {
            bail!("package ID specification `{spec}` did not match any packages");
        }
        let crate_name = name.replace('-', "_");
        let mut target_names: BTreeSet<String> =
            BTreeSet::from([name.to_owned(), crate_name.clone()]);
        if let Some(member) = member
            && let Ok(defs) = manifest::read_targets(&member.manifest_dir.join("Cargo.toml"))
        {
            target_names.extend(defs.into_iter().map(|d| d.name));
        }

        let mut doomed: Vec<PathBuf> = Vec::new();
        if let Ok(entries) = fs::read_dir(profile_dir.join("deps")) {
            for entry in entries.flatten() {
                let file = entry.file_name().to_string_lossy().into_owned();
                if deps_file_belongs(&file, &crate_name) {
                    doomed.push(entry.path());
                }
            }
        }
        // Final outputs of workspace members live next to `deps/`.
        if member.is_some()
            && let Ok(entries) = fs::read_dir(profile_dir)
        {
            for entry in entries.flatten() {
                if !entry.path().is_file() {
                    continue;
                }
                let file = entry.file_name().to_string_lossy().into_owned();
                let stem = file
                    .strip_suffix(".exe")
                    .or_else(|| file.strip_suffix(".pdb"))
                    .unwrap_or(&file);
                let base = ["-example", "-test", "-bench"]
                    .iter()
                    .find_map(|suffix| stem.strip_suffix(suffix))
                    .unwrap_or(stem);
                if target_names.contains(base) {
                    doomed.push(entry.path());
                }
            }
        }

        for path in doomed {
            if dry_run {
                reporter.info(&format!("would remove {}", display(&path)));
            } else if path.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
            removed += 1;
        }
    }
    reporter.info(&format!(
        "{} {removed} files",
        if dry_run { "would remove" } else { "removed" }
    ));
    Ok(())
}
