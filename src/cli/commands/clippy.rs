use anyhow::Result;

use crate::cli::Cmd;
use crate::graph;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Clippy {
        path,
        release,
        common,
        args,
    } = command
    else {
        unreachable!("`Clippy` is dispatched by its own variant")
    };

    set_env("UPDRAFT_RUSTC", "clippy-driver");
    if !args.is_empty() {
        set_env("UPDRAFT_RUSTC_ARGS", args.join(" "));
    }
    let settings = settings_from_common(&common, release, true, globals);
    let (profile, _) = build_project(
        path,
        &settings,
        graph::TargetSelection::default(),
        &graph::TargetNameFilter::default(),
        reporter,
    )?;
    reporter.finish(&profile);

    Ok(())
}
