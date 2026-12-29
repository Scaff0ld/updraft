use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Remove {
        dependencies,
        dev,
        build,
        target,
        package,
        manifest_path,
        dry_run,
    } = command
    else {
        unreachable!("`Remove` is dispatched by its own variant")
    };

    compat::run_remove(compat::RemoveArgs {
        dependencies,
        dev,
        build,
        target,
        package,
        manifest_path,
        dry_run,
        reporter,
    })?;

    Ok(())
}
