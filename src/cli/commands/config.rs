use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

use crate::cli::{Cmd, ConfigSubcmd, compat};
use crate::config;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let reporter = &cx.reporter;
    let Cmd::Config {
        sub,
        key,
        global,
        set: assignment,
        unset,
        json,
        path,
    } = command
    else {
        unreachable!("`Config` is dispatched by its own variant")
    };

    if let Some(ConfigSubcmd::Get {
        key,
        format,
        show_origin,
        merged,
    }) = sub
    {
        compat::run_config_get(
            key.as_deref(),
            &format,
            show_origin,
            merged == "yes",
            Path::new("."),
        )?;
        return Ok(());
    }

    let start = path.unwrap_or_else(|| PathBuf::from("."));
    let file = if global {
        config::global_path()
    } else {
        config::project_path(&start)
            .unwrap_or_else(|| start.join(".updraft").join(config::FILE_NAME))
    };
    if let Some(assignment) = assignment {
        let (name, value) = assignment
            .split_once('=')
            .ok_or_else(|| anyhow!("expected KEY=VALUE"))?;
        config::set(&file, name.trim(), value.trim())?;
        reporter.info(&format!("set {name} in {}", display(&file)));
    } else if let Some(name) = unset {
        config::unset(&file, &name)?;
        reporter.info(&format!("unset {name} in {}", display(&file)));
    } else {
        let loaded = if global {
            config::read(&config::global_path()).unwrap_or_default()
        } else {
            config::load(&start)?
        };
        let values = config::flatten(&loaded);
        if let Some(name) = key {
            println!("{}", values.get(&name).map(String::as_str).unwrap_or(""));
        } else if json {
            println!("{}", serde_json::to_string_pretty(&values)?);
        } else {
            for (name, value) in values {
                println!("{name} = {value}");
            }
        }
    }

    Ok(())
}
