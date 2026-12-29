use anyhow::Result;

use crate::cli::{Cmd, compat};

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Info {
        spec,
        registry,
        index,
    } = command
    else {
        unreachable!("`Info` is dispatched by its own variant")
    };

    compat::run_info(&spec, registry.as_deref(), index.as_deref())?;

    Ok(())
}
