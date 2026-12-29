use std::path::Path;

use anyhow::Result;

use crate::cli::Cmd;
use crate::registry as registry_mod;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Owner {
        crate_name,
        add,
        remove,
        list,
        registry,
        index,
        token,
    } = command
    else {
        unreachable!("`Owner` is dispatched by its own variant")
    };

    let crate_name = match crate_name {
        Some(name) => name,
        None => infer_crate_name(Path::new("."))?,
    };
    let show_list = list || (add.is_empty() && remove.is_empty());
    if !add.is_empty() {
        if let Some(msg) = registry_mod::change_owners(
            &crate_name,
            &add,
            true,
            registry.as_deref(),
            index.as_deref(),
            token.as_deref(),
            Path::new("."),
        )? {
            reporter.info(&msg);
        } else {
            reporter.info(&format!("added {} to {crate_name}", add.join(", ")));
        }
    }
    if !remove.is_empty() {
        registry_mod::change_owners(
            &crate_name,
            &remove,
            false,
            registry.as_deref(),
            index.as_deref(),
            token.as_deref(),
            Path::new("."),
        )?;
        reporter.info(&format!("removed {} from {crate_name}", remove.join(", ")));
    }
    if show_list {
        for owner in registry_mod::list_owners(
            &crate_name,
            registry.as_deref(),
            index.as_deref(),
            token.as_deref(),
            Path::new("."),
        )? {
            match (owner.name.as_deref(), owner.email.as_deref()) {
                (Some(name), Some(email)) => println!("{} ({name} <{email}>)", owner.login),
                (Some(s), None) | (None, Some(s)) => println!("{} ({s})", owner.login),
                (None, None) => println!("{}", owner.login),
            }
        }
    }

    Ok(())
}
