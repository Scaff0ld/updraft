use std::{env, path::PathBuf, process::Command};

use anyhow::{Context, Result, bail};

use crate::cli::Cmd;
use crate::report::{Reporter, State};
use crate::{config, graph, manifest};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Test {
        test_name,
        release,
        no_run,
        no_fail_fast,
        doc,
        targets,
        common,
        args,
    } = command
    else {
        unreachable!("`Test` is dispatched by its own variant")
    };

    let mut settings = settings_from_common(&common, release, false, globals);
    if settings.profile.is_none() {
        settings.default_profile = Some("test");
    }
    if doc {
        if has_any_target_flag(&targets) {
            bail!("can't mix --doc with other target selecting options");
        }
        if no_run {
            bail!("can't skip running doc tests with --no-run");
        }
        let selection = graph::TargetSelection {
            lib: true,
            bins: false,
            examples: false,
            tests: false,
            benches: false,
        };
        let (profile, _) = build_project(
            None,
            &settings,
            selection,
            &graph::TargetNameFilter::default(),
            reporter,
        )?;
        let mut doc_args = Vec::new();
        if let Some(name) = &test_name {
            doc_args.push(name.clone());
        }
        doc_args.extend(args);
        run_doctests(&settings, &profile, &doc_args)?;
        reporter.finish(&profile);
    } else {
        let (selection, name_filter) = selection_from_test_args(&targets, test_name.is_some());
        let (profile, result) = build_project(None, &settings, selection, &name_filter, reporter)?;
        if result.binaries.is_empty() {
            bail!("the selected packages define no tests");
        }
        if !no_run {
            let mut test_args = Vec::new();
            if let Some(name) = test_name {
                test_args.push(name);
            }
            test_args.extend(args);
            run_binaries(
                &result.binaries,
                "test",
                &profile,
                &test_args,
                no_fail_fast,
                reporter,
            )?;
        } else {
            reporter.finish(&profile);
        }
    }

    Ok(())
}

pub(crate) fn run_doctests(settings: &BuildSettings, profile: &str, args: &[String]) -> Result<()> {
    let start = settings
        .manifest_path
        .clone()
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = settings
        .target_dir
        .clone()
        .or(loaded.build.target_dir.clone())
        .unwrap_or_else(|| workspace.root.join("target"));
    let deps_dir = target_root.join("updraft").join(profile).join("deps");
    let pkgs = select_workspace_packages(
        &workspace,
        &settings.packages,
        settings.workspace,
        &settings.exclude,
    )?;
    for pkg in pkgs {
        let targets = manifest::read_targets(&pkg.manifest_dir.join("Cargo.toml"))?;
        if let Some(lib) = targets
            .iter()
            .find(|target| target.kind == manifest::TargetKind::Lib && !target.proc_macro)
        {
            let crate_name = lib.name.replace('-', "_");
            let edition = lib.edition.as_deref().unwrap_or(&pkg.edition);
            let mut cmd = Command::new("rustdoc");
            cmd.arg(pkg.manifest_dir.join(&lib.path))
                .arg("--crate-name")
                .arg(&crate_name)
                .arg("--test")
                .arg("--edition")
                .arg(edition);
            for lint in &pkg.lints {
                cmd.arg(lint);
            }
            cmd.arg("-L")
                .arg(format!("dependency={}", display(&deps_dir)));
            let lib_rlib = deps_dir.join(format!("lib{crate_name}.rlib"));
            if lib_rlib.is_file() {
                cmd.arg("--extern")
                    .arg(format!("{crate_name}={}", display(&lib_rlib)));
            }
            if !args.is_empty() {
                cmd.arg("--test-args").arg(args.join(" "));
            }
            let status = cmd.status().context("running rustdoc --test")?;
            if !status.success() {
                bail!("doc tests failed for `{}`", pkg.name);
            }
        }
    }
    Ok(())
}

pub(crate) fn run_binaries(
    binaries: &[PathBuf],
    phase: &str,
    profile: &str,
    extra_args: &[String],
    no_fail_fast: bool,
    reporter: &Reporter,
) -> Result<()> {
    reporter.begin_phase(phase);
    let total = binaries.len();
    let mut failures = Vec::new();
    for (index, binary) in binaries.iter().enumerate() {
        reporter.status(phase, State::Running, &display(binary), index + 1, total);
        reporter.newline();
        let mut command = match env::var_os("UPDRAFT_TARGET_RUNNER") {
            Some(runner) => {
                let mut command = Command::new(runner);
                command.arg(binary);
                command
            }
            None => Command::new(binary),
        };
        command.args(extra_args);
        let status = command.status()?;
        if !status.success() {
            if no_fail_fast {
                failures.push(display(binary));
            } else {
                bail!("{phase} failed: {}", display(binary));
            }
        }
    }
    if !failures.is_empty() {
        bail!("{phase} failed: {}", failures.join(", "));
    }
    reporter.finish(profile);
    Ok(())
}
