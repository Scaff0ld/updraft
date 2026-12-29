use anyhow::Result;

use super::{Cmd, cargo_bridge::GlobalFlags};
use crate::report::Reporter;

mod add;
mod bench;
mod build;
mod check;
mod clean;
mod clippy;
mod config;
mod daemon;
mod doc;
mod environment;
mod external;
mod fetch;
mod fix;
mod fmt;
mod gc;
mod generate_lockfile;
mod info;
mod init;
mod install;
mod locate_project;
mod login;
mod logout;
mod manifest;
mod metadata;
mod miri;
mod new;
mod owner;
mod package;
mod pkgid;
mod publish;
mod read_manifest;
mod remove;
mod report;
mod resolve;
mod run;
mod rustc;
mod rustdoc;
mod search;
mod shared;
mod store;
mod test;
mod tree;
mod uninstall;
mod update;
mod vendor;
mod verify_project;
mod version;
mod yank;

pub(crate) use shared::{display, set_env};
pub(crate) use version::print_version;

/// What every command needs besides its own arguments.
pub(crate) struct Cx<'a> {
    pub globals: GlobalFlags<'a>,
    pub reporter: Reporter,
}

pub(crate) fn dispatch(cx: &Cx, command: Cmd) -> Result<()> {
    match command {
        cmd @ Cmd::Manifest { .. } => manifest::run(cx, cmd),
        cmd @ Cmd::Store { .. } => store::run(cx, cmd),
        cmd @ Cmd::Environment => environment::run(cx, cmd),
        cmd @ Cmd::Tree { .. } => tree::run(cx, cmd),
        cmd @ Cmd::Build { .. } => build::run(cx, cmd),
        cmd @ Cmd::Check { .. } => check::run(cx, cmd),
        cmd @ Cmd::Test { .. } => test::run(cx, cmd),
        cmd @ Cmd::Bench { .. } => bench::run(cx, cmd),
        cmd @ Cmd::Run { .. } => run::run(cx, cmd),
        cmd @ Cmd::Doc { .. } => doc::run(cx, cmd),
        cmd @ Cmd::Fetch { .. } => fetch::run(cx, cmd),
        cmd @ Cmd::Metadata { .. } => metadata::run(cx, cmd),
        cmd @ Cmd::LocateProject { .. } => locate_project::run(cx, cmd),
        cmd @ Cmd::ReadManifest { .. } => read_manifest::run(cx, cmd),
        cmd @ Cmd::VerifyProject { .. } => verify_project::run(cx, cmd),
        cmd @ Cmd::Info { .. } => info::run(cx, cmd),
        cmd @ Cmd::Pkgid { .. } => pkgid::run(cx, cmd),
        cmd @ Cmd::Config { .. } => config::run(cx, cmd),
        cmd @ Cmd::Add { .. } => add::run(cx, cmd),
        cmd @ Cmd::Remove { .. } => remove::run(cx, cmd),
        cmd @ Cmd::GenerateLockfile { .. } => generate_lockfile::run(cx, cmd),
        cmd @ Cmd::Resolve { .. } => resolve::run(cx, cmd),
        cmd @ Cmd::Update { .. } => update::run(cx, cmd),
        Cmd::Version => {
            version::run(cx.globals);
            Ok(())
        }
        cmd @ Cmd::Clippy { .. } => clippy::run(cx, cmd),
        cmd @ Cmd::Fmt { .. } => fmt::run(cx, cmd),
        cmd @ Cmd::Fix { .. } => fix::run(cx, cmd),
        cmd @ Cmd::Miri { .. } => miri::run(cx, cmd),
        cmd @ Cmd::Init { .. } => init::run(cx, cmd),
        cmd @ Cmd::New { .. } => new::run(cx, cmd),
        cmd @ Cmd::Install { .. } => install::run(cx, cmd),
        cmd @ Cmd::Uninstall { .. } => uninstall::run(cx, cmd),
        cmd @ Cmd::Login { .. } => login::run(cx, cmd),
        cmd @ Cmd::Logout { .. } => logout::run(cx, cmd),
        cmd @ Cmd::Owner { .. } => owner::run(cx, cmd),
        cmd @ Cmd::Search { .. } => search::run(cx, cmd),
        cmd @ Cmd::Yank { .. } => yank::run(cx, cmd),
        cmd @ Cmd::Publish { .. } => publish::run(cx, cmd),
        cmd @ Cmd::Package { .. } => package::run(cx, cmd),
        cmd @ Cmd::Vendor { .. } => vendor::run(cx, cmd),
        cmd @ Cmd::Report { .. } => report::run(cx, cmd),
        cmd @ Cmd::Rustc { .. } => rustc::run(cx, cmd),
        cmd @ Cmd::Rustdoc { .. } => rustdoc::run(cx, cmd),
        Cmd::Help { command } => {
            use clap::CommandFactory;
            let mut cmd = super::Cli::command();
            if let Some(name) = command {
                cmd = cmd
                    .find_subcommand_mut(&name)
                    .ok_or_else(|| anyhow::anyhow!("no such command: `{name}`"))?
                    .clone();
            }
            cmd.print_help()?;
            println!();
            Ok(())
        }
        Cmd::GitCheckout { .. } => external::git_checkout(),
        Cmd::Daemon => daemon::serve(),
        Cmd::DaemonStop => daemon::stop(),
        Cmd::Gc => gc::run_gc(false, &cx.reporter),
        cmd @ Cmd::Clean { .. } => clean::run(cx, cmd),
        Cmd::External(args) => external::run(&args),
    }
}
