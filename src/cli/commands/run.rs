use std::{path::PathBuf, process::Command};

use anyhow::{Result, anyhow, bail};

use crate::cli::Cmd;
use crate::report::State;
use crate::{graph, manifest};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Run {
        release,
        bin,
        example,
        common,
        args,
    } = command
    else {
        unreachable!("`Run` is dispatched by its own variant")
    };

    let (selection, name_filter) = if let Some(b) = &bin {
        (
            graph::TargetSelection {
                lib: true,
                bins: false,
                examples: false,
                tests: false,
                benches: false,
            },
            graph::TargetNameFilter {
                bins: vec![b.clone()],
                ..Default::default()
            },
        )
    } else if let Some(e) = &example {
        (
            graph::TargetSelection {
                lib: true,
                bins: false,
                examples: false,
                tests: false,
                benches: false,
            },
            graph::TargetNameFilter {
                examples: vec![e.clone()],
                ..Default::default()
            },
        )
    } else {
        (
            graph::TargetSelection {
                lib: true,
                bins: true,
                examples: false,
                tests: false,
                benches: false,
            },
            graph::TargetNameFilter::default(),
        )
    };
    let settings = settings_from_common(&common, release, false, globals);
    let (profile, result) = build_project(None, &settings, selection, &name_filter, reporter)?;

    let default_run = if bin.is_none() && example.is_none() {
        let start = settings
            .manifest_path
            .clone()
            .unwrap_or_else(|| PathBuf::from("."));
        manifest::load_workspace(&start)
            .ok()
            .and_then(|ws| ws.packages.first().cloned())
            .and_then(|p| manifest::read_default_run(&p.manifest_dir.join("Cargo.toml")))
    } else {
        None
    };

    let wanted = bin
        .as_deref()
        .or(example.as_deref())
        .or(default_run.as_deref());
    let binary = if let Some(w) = wanted {
        // Match the target name first (a `[[bin]] filename` can rename the
        // file), then the file stem, which for examples carries a suffix.
        let is_example = example.is_some();
        let index = result
            .binary_targets
            .iter()
            .position(|name| name == w)
            .or_else(|| {
                result.binaries.iter().position(|candidate| {
                    candidate
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .map(|stem| stem == w || (is_example && stem == format!("{w}-example")))
                        .unwrap_or(false)
                })
            })
            .ok_or_else(|| anyhow!("no binary target named `{w}`"))?;
        &result.binaries[index]
    } else if result.binaries.len() == 1 {
        &result.binaries[0]
    } else if result.binaries.is_empty() {
        bail!("a bin target must be available for `updraft run`");
    } else {
        let names: Vec<String> = result
            .binaries
            .iter()
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
            .collect();
        bail!(
            "`updraft run` could not determine which binary to run. Use the `--bin` option to specify a binary, or the `default-run` manifest key.\nAvailable binaries: {}",
            names.join(", ")
        );
    };
    reporter.begin_phase("run");
    reporter.status("run", State::Running, &display(binary), 1, 1);
    reporter.newline();
    let status = Command::new(binary).args(&args).status()?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    reporter.finish(&profile);

    Ok(())
}
