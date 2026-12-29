use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Metadata {
        path,
        no_deps,
        format_version,
        filter_platform,
        features,
        all_features,
        no_default_features,
        manifest_path,
    } = command
    else {
        unreachable!("`Metadata` is dispatched by its own variant")
    };

    compat::run_metadata(compat::MetadataArgs {
        path,
        manifest_path,
        no_deps,
        format_version,
        filter_platforms: &filter_platform,
        features: &features,
        all_features,
        no_default_features,
        offline: globals.offline || globals.frozen,
        locked: globals.locked || globals.frozen,
        reporter,
    })?;

    Ok(())
}
