//! Execution of the subcommands.

use std::{env, path::Path, process::Command};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser};

use crate::{config, report};

use report::{Reporter, Verbosity};

use super::{
    Cli,
    cargo_bridge::{self, GlobalFlags},
    commands::{self, Cx, display, set_env},
};

pub fn run() -> Result<()> {
    let raw_args: Vec<std::ffi::OsString> = env::args_os().collect();
    let expanded_args = cargo_bridge::expand_aliases(raw_args)?;
    let cli = Cli::parse_from(expanded_args);

    if handle_unstable_flags(&cli.unstable)? {
        return Ok(());
    }

    if let Some(dir) = &cli.directory {
        env::set_current_dir(dir).with_context(|| {
            format!("could not change to requested directory `{}`", display(dir))
        })?;
    }

    config::set_overrides(&cli.config);
    let initial_config = config::load(Path::new(".")).unwrap_or_default();
    if let Some(value) = &initial_config.http.timeout {
        set_env("UPDRAFT_HTTP_TIMEOUT", value.to_string());
    }
    if let Some(value) = &initial_config.http.proxy {
        set_env("UPDRAFT_HTTP_PROXY", value);
    }
    if let Some(value) = &initial_config.http.user_agent {
        set_env("UPDRAFT_HTTP_USER_AGENT", value);
    }
    if let Some(value) = &cli.color {
        set_env("UPDRAFT_COLOR", value.to_ascii_lowercase());
    } else if let Some(value) = &initial_config.term.color {
        set_env("UPDRAFT_COLOR", value);
    }
    if initial_config.term.unicode == Some(false) {
        set_env("UPDRAFT_UI", "ascii");
    }

    let verbosity = if cli.quiet {
        Verbosity::Quiet
    } else if cli.verbose > 0 {
        Verbosity::Verbose
    } else if initial_config.term.quiet == Some(true) {
        Verbosity::Quiet
    } else if initial_config.term.verbose == Some(true) {
        Verbosity::Verbose
    } else {
        Verbosity::Normal
    };
    let reporter = Reporter::new(verbosity);

    if cli.version {
        commands::print_version(cli.verbose);
        return Ok(());
    }
    if cli.list {
        cargo_bridge::print_command_list(cli.verbose);
        return Ok(());
    }
    if let Some(code) = &cli.explain {
        let status = Command::new("rustc")
            .args(["--explain", code])
            .status()
            .context("running `rustc --explain`")?;
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1));
        }
        return Ok(());
    }

    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        println!();
        return Ok(());
    };

    let globals = GlobalFlags {
        quiet: cli.quiet,
        verbose: cli.verbose,
        color: cli.color.as_deref(),
        locked: cli.locked,
        offline: cli.offline,
        frozen: cli.frozen,
    };

    let cx = Cx { globals, reporter };
    commands::dispatch(&cx, command)
}

/// Cargo gates many options behind `-Z`. Updraft exposes them as regular
/// flags, so `-Z unstable-options` is accepted for compatibility. Returns
/// `true` when the flags were fully handled and no command should run.
fn handle_unstable_flags(flags: &[String]) -> Result<bool> {
    for flag in flags {
        let name = flag.split('=').next().unwrap_or(flag);
        match name {
            "unstable-options" => {}
            "help" => {
                println!("updraft does not require `-Z` for Cargo's unstable options:");
                println!("they are available as regular flags (`--artifact-dir`, `--timings`,");
                println!("`--unit-graph`, `--keep-going`, `rustc --print`, ...).");
                println!();
                println!("`-Z unstable-options` is accepted for compatibility; other `-Z` flags");
                println!("are not supported.");
                return Ok(true);
            }
            other => bail!(
                "`-Z {other}` is not supported by updraft; Cargo's unstable options are \
                 exposed as regular flags (run `updraft -Z help`)"
            ),
        }
    }
    Ok(false)
}
