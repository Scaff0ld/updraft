use anyhow::Result;

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Check {
        path,
        release,
        targets,
        common,
    } = command
    else {
        unreachable!("`Check` is dispatched by its own variant")
    };

    let (selection, name_filter) = selection_from_build_args(&targets);
    let settings = settings_from_common(&common, release, true, globals);
    let (profile, result) = build_project(path, &settings, selection, &name_filter, reporter)?;
    for binary in &result.binaries {
        reporter.info(&format!("binary: {}", display(binary)));
    }
    reporter.finish(&profile);

    Ok(())
}
