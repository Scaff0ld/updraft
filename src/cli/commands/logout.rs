use anyhow::Result;

use crate::cli::Cmd;
use crate::registry as registry_mod;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Logout { registry } = command else {
        unreachable!("`Logout` is dispatched by its own variant")
    };

    let reg = registry.as_deref().unwrap_or("crates-io");
    registry_mod::remove_token(reg)?;
    reporter.info(&format!("removed token for `{reg}`"));

    Ok(())
}
