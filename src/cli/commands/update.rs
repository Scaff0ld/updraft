use anyhow::Result;

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Update {
        specs,
        package,
        precise,
        recursive,
        workspace,
        dry_run,
        manifest_path,
        ignore_rust_version,
    } = command
    else {
        unreachable!("`Update` is dispatched by its own variant")
    };

    let mut combined = specs;
    combined.extend(package);
    resolve_or_update(ResolveOrUpdateArgs {
        path: manifest_path,
        is_update: true,
        specs: &combined,
        precise: precise.as_deref(),
        dry_run,
        offline: globals.offline || globals.frozen,
        flags: &ResolveFlags {
            recursive,
            workspace_only: workspace,
            ignore_rust_version,
        },
        reporter,
    })?;

    Ok(())
}
