use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};

use crate::cli::Cmd;
use crate::manifest;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Fmt {
        path,
        check,
        manifest_path,
        args,
    } = command
    else {
        unreachable!("`Fmt` is dispatched by its own variant")
    };

    let start = manifest_path.or(path).unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let mut files = Vec::new();
    collect_files(&workspace.root, &mut files)?;
    files.retain(|path| path.extension().and_then(|e| e.to_str()) == Some("rs"));
    let mut status_ok = true;
    for file in files {
        let mut command = Command::new("rustfmt");
        if check {
            command.arg("--check");
        }
        command.args(&args);
        let status = command.arg(&file).status().context("running rustfmt")?;
        status_ok &= status.success();
    }
    if !status_ok {
        bail!("formatting check failed");
    }

    Ok(())
}

pub(crate) fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name == "target" || name == ".git" || name == "vendor" || name.starts_with('.') {
                continue;
            }
            collect_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}
