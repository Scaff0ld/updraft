use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::ReadManifest {
        path,
        manifest_path,
        no_deps: _,
    } = command
    else {
        unreachable!("`ReadManifest` is dispatched by its own variant")
    };

    compat::run_read_manifest(path, manifest_path)?;

    Ok(())
}
