use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Build {
        path,
        release,
        check,
        artifact_dir,
        targets,
        common,
    } = command
    else {
        unreachable!("`Build` is dispatched by its own variant")
    };

    let (selection, name_filter) = selection_from_build_args(&targets);
    let settings = settings_from_common(&common, release, check, globals);
    let (profile, result) = build_project(path, &settings, selection, &name_filter, reporter)?;
    if let Some(dir) = artifact_dir {
        copy_artifacts(&result.binaries, &dir)?;
    }
    for binary in &result.binaries {
        reporter.info(&format!("binary: {}", display(binary)));
    }
    reporter.finish(&profile);

    Ok(())
}

pub(crate) fn copy_artifacts(binaries: &[PathBuf], dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for bin in binaries {
        if let Some(name) = bin.file_name() {
            fs::copy(bin, dest.join(name))?;
        }
    }
    Ok(())
}
