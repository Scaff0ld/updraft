use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::VerifyProject {
        path,
        manifest_path,
    } = command
    else {
        unreachable!("`VerifyProject` is dispatched by its own variant")
    };

    compat::run_verify_project(path, manifest_path)?;

    Ok(())
}
