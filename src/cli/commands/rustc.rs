use std::{env, process::Command};

use anyhow::Result;

use crate::cli::Cmd;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Rustc {
        path,
        crate_type,
        print,
        release,
        targets,
        common,
        args,
    } = command
    else {
        unreachable!("`Rustc` is dispatched by its own variant")
    };

    // Cargo gates `--print` behind `-Z unstable-options`; here it is a normal
    // flag and skips the build entirely.
    if let Some(info) = print {
        return print_compiler_info(&info, common.target.as_deref(), &args);
    }

    let mut rustc_args = args;
    for kind in crate_type {
        rustc_args.extend(["--crate-type".to_owned(), kind]);
    }
    if !rustc_args.is_empty() {
        set_env("UPDRAFT_RUSTC_ARGS", rustc_args.join(" "));
    }
    let (selection, name_filter) = selection_from_build_args(&targets);
    let settings = settings_from_common(&common, release, false, globals);
    let (profile, result) = build_project(path, &settings, selection, &name_filter, reporter)?;
    for binary in &result.binaries {
        reporter.info(&format!("binary: {}", display(binary)));
    }
    reporter.finish(&profile);

    Ok(())
}

/// Runs `rustc --print <INFO>` with the target and extra compiler flags,
/// without compiling anything.
fn print_compiler_info(info: &str, target: Option<&str>, args: &[String]) -> Result<()> {
    let driver = env::var("UPDRAFT_RUSTC").unwrap_or_else(|_| "rustc".into());
    let mut command = Command::new(driver);
    if let Some(target) = target {
        command.arg("--target").arg(target);
    }
    if let Ok(extra) = env::var("UPDRAFT_RUSTC_ARGS") {
        command.args(extra.split_whitespace());
    }
    command.args(args);
    command.arg("--print").arg(info);
    let status = command.status()?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
