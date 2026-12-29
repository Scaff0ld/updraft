use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::LocateProject {
        path,
        workspace,
        message_format,
        manifest_path,
    } = command
    else {
        unreachable!("`LocateProject` is dispatched by its own variant")
    };

    compat::run_locate_project(path, manifest_path, workspace, message_format.as_deref())?;

    Ok(())
}
