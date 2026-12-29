use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Tree {
        path,
        depth,
        invert,
        prune,
        edges,
        prefix,
        no_dedupe,
        duplicates,
        charset,
        format,
        package,
        workspace,
        exclude,
        features,
        all_features,
        no_default_features,
        target,
        manifest_path,
    } = command
    else {
        unreachable!("`Tree` is dispatched by its own variant")
    };

    compat::run_tree(
        path,
        manifest_path,
        depth,
        invert,
        prune,
        edges,
        &prefix,
        no_dedupe,
        duplicates,
        charset.as_deref(),
        &format,
        package,
        workspace,
        exclude,
        features,
        all_features,
        no_default_features,
        target,
        globals.offline || globals.frozen,
        globals.locked || globals.frozen,
        reporter,
    )?;

    Ok(())
}
