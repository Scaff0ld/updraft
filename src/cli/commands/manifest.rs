use std::path::PathBuf;

use anyhow::Result;

use crate::cli::Cmd;
use crate::manifest;

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Manifest { path, json } = command else {
        unreachable!("`Manifest` is dispatched by its own variant")
    };

    let start = path.unwrap_or_else(|| PathBuf::from("."));
    let ws = manifest::load_workspace(&start)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&ws)?);
    } else {
        println!("workspace: {}", display(&ws.root));
        for pkg in &ws.packages {
            println!(
                "\n{} {}  [{}]",
                pkg.name,
                pkg.version,
                display(&pkg.manifest_dir)
            );
            if pkg.dependencies.is_empty() {
                println!("  (no dependencies)");
            } else {
                for dep in &pkg.dependencies {
                    let spec = dep
                        .req
                        .clone()
                        .or_else(|| dep.path.as_ref().map(|p| format!("path:{}", p.display())))
                        .or_else(|| dep.git.clone().map(|g| format!("git:{g}")))
                        .unwrap_or_else(|| "?".into());
                    let target = dep
                        .target
                        .as_ref()
                        .map(|t| format!(" @{t}"))
                        .unwrap_or_default();
                    println!(
                        "  {:<5} {:<28} {}{}",
                        kind(dep.kind),
                        dep.name,
                        spec,
                        target
                    );
                }
            }
        }
    }

    Ok(())
}
