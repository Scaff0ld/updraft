use anyhow::Result;

use crate::cli::{Cmd, compat};
use crate::store;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Uninstall {
        specs,
        package,
        root,
        bin,
    } = command
    else {
        unreachable!("`Uninstall` is dispatched by its own variant")
    };

    let specs: Vec<String> = specs.into_iter().chain(package).collect();
    let default_bin = store::Store::open()?.root().join("../../bin");
    let bin_dir = root.map(|r| r.join("bin")).unwrap_or(default_bin);
    compat::uninstall_tracked(&bin_dir, &specs, &bin, reporter)?;

    Ok(())
}
