use anyhow::{Result, bail};

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::GenerateLockfile {
        path,
        manifest_path,
        ignore_rust_version,
        publish_time,
    } = command
    else {
        unreachable!("`GenerateLockfile` is dispatched by its own variant")
    };

    if publish_time.is_some() {
        // TODO: CHECK THIS
        bail!("`--publish-time` is not supported by updraft yet");
    }
    resolve_or_update(ResolveOrUpdateArgs {
        path: manifest_path.or(path),
        is_update: false,
        specs: &[],
        precise: None,
        dry_run: false,
        offline: globals.offline || globals.frozen,
        flags: &ResolveFlags {
            ignore_rust_version,
            ..Default::default()
        },
        reporter,
    })?;

    Ok(())
}
