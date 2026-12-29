use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Pkgid {
        spec,
        package,
        manifest_path,
    } = command
    else {
        unreachable!("`Pkgid` is dispatched by its own variant")
    };

    compat::run_pkgid(spec.as_deref(), package.as_deref(), manifest_path)?;

    Ok(())
}
