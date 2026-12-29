use std::path::Path;

use anyhow::Result;

use crate::cli::Cmd;
use crate::registry as registry_mod;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Login {
        token,
        registry,
        args: _,
    } = command
    else {
        unreachable!("`Login` is dispatched by its own variant")
    };

    let reg = registry.as_deref().unwrap_or("crates-io");
    let token = match token {
        Some(token) => token,
        None => {
            if let Some(url) = registry_mod::login_url(Some(reg), None, Path::new(".")) {
                eprintln!("please paste the API Token found on {url} below");
            } else {
                eprint!("Registry token: ");
            }
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            line.trim().to_owned()
        }
    };
    registry_mod::set_token(reg, &token)?;
    reporter.info(&format!("saved token for `{reg}`"));

    Ok(())
}
