use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::cli::Cmd;
use crate::graph;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Miri {
        path,
        release,
        common,
        args,
    } = command
    else {
        unreachable!("`Miri` is dispatched by its own variant")
    };

    let selection = graph::TargetSelection {
        lib: false,
        bins: false,
        examples: false,
        tests: true,
        benches: false,
    };
    let settings = settings_from_common(&common, release, false, globals);
    let (_, result) = build_project(
        path,
        &settings,
        selection,
        &graph::TargetNameFilter::default(),
        reporter,
    )?;
    for binary in result.binaries {
        let status = Command::new("miri")
            .arg(&binary)
            .args(&args)
            .status()
            .context("running miri")?;
        if !status.success() {
            bail!("miri failed for {}", display(&binary));
        }
    }

    Ok(())
}
