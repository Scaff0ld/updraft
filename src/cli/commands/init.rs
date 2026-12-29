use std::path::PathBuf;

use anyhow::Result;

use crate::cli::Cmd;
use crate::config;

use super::Cx;
use super::new::{create_package, init_vcs};
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Init {
        path,
        lib,
        bin,
        name,
        edition,
        vcs,
        registry: _,
    } = command
    else {
        unreachable!("`Init` is dispatched by its own variant")
    };

    let dir = path.unwrap_or_else(|| PathBuf::from("."));
    let is_lib = lib && !bin;
    create_package(&dir, is_lib, name, edition.as_deref(), true)?;
    let vcs = vcs
        .or_else(|| {
            config::load(&dir)
                .ok()
                .and_then(|config| config.cargo_new.vcs)
        })
        .or_else(|| Some("git".into()));
    init_vcs(&dir, vcs.as_deref())?;
    reporter.info(&format!("created package in {}", display(&dir)));

    Ok(())
}
