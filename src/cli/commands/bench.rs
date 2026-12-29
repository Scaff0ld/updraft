use anyhow::{Result, bail};

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;
use super::test::run_binaries;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Bench {
        bench_name,
        no_run,
        no_fail_fast,
        targets,
        common,
        args,
    } = command
    else {
        unreachable!("`Bench` is dispatched by its own variant")
    };

    let (selection, name_filter) = selection_from_bench_args(&targets);
    let mut settings = settings_from_common(&common, true, false, globals);
    if settings.profile.is_none() {
        settings.default_profile = Some("bench");
    }
    let (profile, result) = build_project(None, &settings, selection, &name_filter, reporter)?;
    if result.binaries.is_empty() {
        bail!("the selected packages define no benchmarks");
    }
    if !no_run {
        let mut bench_args = vec!["--bench".to_owned()];
        if let Some(name) = bench_name {
            bench_args.push(name);
        }
        bench_args.extend(args);
        run_binaries(
            &result.binaries,
            "bench",
            &profile,
            &bench_args,
            no_fail_fast,
            reporter,
        )?;
    } else {
        reporter.finish(&profile);
    }

    Ok(())
}
