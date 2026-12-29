use std::path::Path;

use anyhow::Result;

use crate::cli::Cmd;
use crate::registry as registry_mod;

use super::Cx;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let _ = cx;
    let Cmd::Search {
        query,
        limit,
        registry,
        index,
    } = command
    else {
        unreachable!("`Search` is dispatched by its own variant")
    };

    let output = registry_mod::search(
        &query,
        limit,
        registry.as_deref(),
        index.as_deref(),
        Path::new("."),
    )?;
    let names: Vec<String> = output
        .results
        .iter()
        .map(|r| format!("{} = \"{}\"", r.name, r.version))
        .collect();
    let width = names.iter().map(|s| s.len()).max().unwrap_or(0) + 4;
    for (label, entry) in names.iter().zip(output.results.iter()) {
        let desc = entry.description.replace('\n', " ");
        if desc.is_empty() {
            println!("{label}");
        } else {
            println!("{label:<width$}# {desc}");
        }
    }
    if output.total > limit as u64 {
        println!(
            "... and {} crates more (use --limit N to see more)",
            output.total - limit as u64
        );
    }

    Ok(())
}
