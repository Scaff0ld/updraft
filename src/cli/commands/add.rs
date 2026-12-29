use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Add {
        crates,
        dev,
        build,
        version,
        features,
        no_default_features,
        default_features,
        optional,
        no_optional,
        public,
        no_public,
        rename,
        path,
        base,
        git,
        branch,
        tag,
        rev,
        registry,
        target,
        package,
        manifest_path,
        dry_run,
        ignore_rust_version,
    } = command
    else {
        unreachable!("`Add` is dispatched by its own variant")
    };

    compat::run_add(
        crates,
        dev,
        build,
        version,
        features,
        no_default_features,
        default_features,
        optional,
        no_optional,
        public,
        no_public,
        rename,
        path,
        base,
        git,
        branch,
        tag,
        rev,
        registry,
        target,
        package,
        manifest_path,
        dry_run,
        ignore_rust_version,
        globals.offline || globals.frozen,
        reporter,
    )?;

    Ok(())
}
