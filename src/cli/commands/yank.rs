use std::path::Path;

use anyhow::{Result, anyhow};

use crate::cli::Cmd;
use crate::registry as registry_mod;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Yank {
        crate_name,
        version_flag,
        version_pos,
        undo,
        registry,
        index,
        token,
    } = command
    else {
        unreachable!("`Yank` is dispatched by its own variant")
    };

    let (parsed_name, parsed_ver) = match crate_name.as_deref() {
        Some(spec) => match spec.split_once('@') {
            Some((k, v)) => (Some(k.to_owned()), Some(v.to_owned())),
            None => (Some(spec.to_owned()), None),
        },
        None => (None, None),
    };
    let krate = match parsed_name {
        Some(k) => k,
        None => infer_crate_name(Path::new("."))?,
    };
    let version = version_flag
        .or(version_pos)
        .or(parsed_ver)
        .ok_or_else(|| anyhow!("`--version` is required"))?;
    registry_mod::yank(
        &krate,
        &version,
        undo,
        registry.as_deref(),
        index.as_deref(),
        token.as_deref(),
        Path::new("."),
    )?;
    reporter.info(&format!(
        "{} {krate}@{version}",
        if undo { "Unyank" } else { "Yank" }
    ));

    Ok(())
}
