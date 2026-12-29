use anyhow::Result;

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Resolve { path } = command else {
        unreachable!("`Resolve` is dispatched by its own variant")
    };

    resolve_or_update(ResolveOrUpdateArgs {
        path,
        is_update: false,
        specs: &[],
        precise: None,
        dry_run: false,
        offline: globals.offline || globals.frozen,
        flags: &ResolveFlags::default(),
        reporter,
    })?;

    Ok(())
}
