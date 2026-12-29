use std::{fs, path::Path, process::Command};

use anyhow::{Result, bail};

use crate::cli::Cmd;
use crate::config;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::New {
        path,
        lib,
        bin,
        name,
        edition,
        vcs,
        registry: _,
    } = command
    else {
        unreachable!("`New` is dispatched by its own variant")
    };

    if path.exists() {
        bail!("destination `{}` already exists", display(&path));
    }
    let is_lib = lib && !bin;
    create_package(&path, is_lib, name, edition.as_deref(), false)?;
    let vcs = vcs
        .or_else(|| {
            config::load(&path)
                .ok()
                .and_then(|config| config.cargo_new.vcs)
        })
        .or_else(|| Some("git".into()));
    init_vcs(&path, vcs.as_deref())?;
    reporter.info(&format!("created package at {}", display(&path)));

    Ok(())
}

pub(crate) fn init_vcs(dir: &Path, vcs: Option<&str>) -> Result<()> {
    if vcs == Some("git") {
        let gitignore = dir.join(".gitignore");
        if !gitignore.exists() {
            let _ = fs::write(&gitignore, "/target\n");
        }
        if !dir.join(".git").exists()
            && let Ok(status) = Command::new("git")
                .arg("init")
                .arg("--quiet")
                .current_dir(dir)
                .status()
            && !status.success()
        {
            bail!("git init failed");
        }
    }
    Ok(())
}

pub(crate) fn create_package(
    dir: &Path,
    lib: bool,
    name: Option<String>,
    edition: Option<&str>,
    preserve_existing: bool,
) -> Result<()> {
    let manifest_path = dir.join("Cargo.toml");
    if preserve_existing && manifest_path.exists() {
        bail!("`updraft init` cannot be run on existing Cargo packages");
    }
    fs::create_dir_all(dir.join("src"))?;
    let name = name.unwrap_or_else(|| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("package")
            .to_owned()
    });
    let edition = edition.unwrap_or("2024");
    fs::write(
        &manifest_path,
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n\n[dependencies]\n"
        ),
    )?;
    let src_file = dir.join("src").join(if lib { "lib.rs" } else { "main.rs" });
    if !(preserve_existing && src_file.exists()) {
        let source = if lib {
            "pub fn add(left: u64, right: u64) -> u64 { left + right }\n"
        } else {
            "fn main() { println!(\"Hello, world!\"); }\n"
        };
        fs::write(&src_file, source)?;
    }
    Ok(())
}
