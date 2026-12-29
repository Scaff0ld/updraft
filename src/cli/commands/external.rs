//! Commands that are intentionally unavailable.

use anyhow::{Result, bail};

use crate::cli::cargo_bridge;

/// `updraft <unknown> ...`: look for an `updraft-<unknown>` / `cargo-<unknown>` binary.
pub(crate) fn run(args: &[std::ffi::OsString]) -> Result<()> {
    cargo_bridge::run_external_subcommand(args)?;
    Ok(())
}

/// Cargo removed `git-checkout`; keep the same error for manifest compatibility.
pub(crate) fn git_checkout() -> Result<()> {
    bail!("`git-checkout` was removed from Cargo and is not available in updraft");
}
