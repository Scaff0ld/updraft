use std::{path::PathBuf, process::Command};

use anyhow::{Context, Result, anyhow, bail};

use crate::cli::Cmd;
use crate::{config, manifest};

use super::Cx;
use super::doc::open_docs;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Rustdoc {
        path,
        open,
        release,
        output_format: _,
        targets,
        common,
        args,
    } = command
    else {
        unreachable!("`Rustdoc` is dispatched by its own variant")
    };

    if !args.is_empty() {
        set_env("UPDRAFT_RUSTDOC_ARGS", args.join(" "));
    }
    let (selection, name_filter) = selection_from_build_args(&targets);
    let settings = settings_from_common(&common, release, true, globals);
    let (profile, _) = build_project(path.clone(), &settings, selection, &name_filter, reporter)?;
    let start = settings
        .manifest_path
        .clone()
        .or(path)
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = settings
        .target_dir
        .clone()
        .or(loaded.build.target_dir.clone())
        .unwrap_or_else(|| workspace.root.join("target"));
    let deps_dir = target_root.join("updraft").join(&profile).join("deps");
    let doc_out = target_root.join("updraft").join("doc");

    let root = &workspace.packages[0];
    let pkg_targets = manifest::read_targets(&root.manifest_dir.join("Cargo.toml"))?;
    let lib = pkg_targets
        .iter()
        .find(|target| target.kind == manifest::TargetKind::Lib && !target.proc_macro)
        .ok_or_else(|| anyhow!("no library to document"))?;
    let mut command = Command::new("rustdoc");
    command
        .arg(root.manifest_dir.join(&lib.path))
        .arg("--crate-name")
        .arg(lib.name.replace('-', "_"))
        .arg("--edition")
        .arg(&root.edition)
        .arg("-L")
        .arg(format!("dependency={}", display(&deps_dir)))
        .arg("--out-dir")
        .arg(&doc_out)
        .args(&args);
    let status = command.status().context("running rustdoc")?;
    if !status.success() {
        bail!("rustdoc failed");
    }
    if open {
        let index = doc_out.join(lib.name.replace('-', "_")).join("index.html");
        open_docs(&index, &loaded, reporter)?;
    }

    Ok(())
}
