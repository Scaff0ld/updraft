use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};

use crate::cli::Cmd;
use crate::graph::UnitKind;
use crate::report::Reporter;
use crate::{config, graph, manifest};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Doc {
        path,
        open,
        no_deps: _,
        document_private_items,
        release,
        output_format: _,
        targets,
        common,
    } = command
    else {
        unreachable!("`Doc` is dispatched by its own variant")
    };

    let (mut selection, name_filter) = selection_from_build_args(&targets);
    let explicit_targets = has_any_target_flag(&targets);
    if !explicit_targets {
        selection = graph::TargetSelection {
            lib: true,
            bins: true,
            examples: false,
            tests: false,
            benches: false,
        };
    }
    let settings = settings_from_common(&common, release, true, globals);

    let start = settings
        .manifest_path
        .clone()
        .or(path.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let loaded = config::load(&workspace.root).unwrap_or_default();
    let target_root = settings
        .target_dir
        .clone()
        .or(loaded.build.target_dir.clone())
        .unwrap_or_else(|| workspace.root.join("target"));

    let selected_pkgs = select_workspace_packages(
        &workspace,
        &settings.packages,
        settings.workspace,
        &settings.exclude,
    )?;
    let mut packages: Vec<(manifest::Package, Vec<manifest::TargetDef>)> = Vec::new();
    for package in selected_pkgs {
        let pkg_targets = manifest::read_targets(&package.manifest_dir.join("Cargo.toml"))?;
        packages.push((package.clone(), pkg_targets));
    }
    let is_doc_target = |target: &manifest::TargetDef| -> bool {
        match target.kind {
            manifest::TargetKind::Lib if !target.proc_macro => {
                (selection.lib && target.doc) || !explicit_targets
            }
            manifest::TargetKind::Bin => {
                (selection.bins && target.doc) || name_filter.bins.contains(&target.name)
            }
            _ => false,
        }
    };
    let reqs_dev = selection.examples || selection.tests || selection.benches;
    let scrape_requested = packages.iter().any(|(package, pkg_targets)| {
        pkg_targets.iter().any(is_doc_target)
            && pkg_targets
                .iter()
                .any(|target| can_scrape(target, package, reqs_dev))
    });
    let scrape_target_crates: Vec<String> = if scrape_requested {
        let mut names: Vec<String> = Vec::new();
        for member in &workspace.packages {
            let member_targets = match packages
                .iter()
                .find(|(package, _)| package.name == member.name)
            {
                Some((_, targets)) => targets.clone(),
                None => manifest::read_targets(&member.manifest_dir.join("Cargo.toml"))
                    .unwrap_or_default(),
            };
            for target in member_targets {
                let name = target.name.replace('-', "_");
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    } else {
        Vec::new()
    };

    let (profile, result) =
        build_project(path.clone(), &settings, selection, &name_filter, reporter)?;

    // Examples are scraped from a full build, not from `--emit=metadata`:
    // rustdoc cannot match the scraped call sites against a `.rmeta` extern.
    let mut scrape_result = None;
    if scrape_requested {
        let scrape_settings = settings_from_common(&common, release, false, globals);
        let mut scrape_selection = selection;
        scrape_selection.examples = true;
        match build_project(
            path.clone(),
            &scrape_settings,
            scrape_selection,
            &name_filter,
            reporter,
        ) {
            Ok((_, built)) => scrape_result = Some(built),
            // Cargo lets scrape units fail without failing `cargo doc`.
            Err(error) => reporter.info(&format!(
                "warning: could not build examples for doc-scrape-examples: {error:#}"
            )),
        }
    }

    let deps_dir = target_root.join("updraft").join(&profile).join("deps");
    let doc_out = target_root.join("updraft").join("doc");
    let scrape_dir = doc_out.join(".scrape");

    let mut first_index = None;
    for (package, pkg_targets) in &packages {
        let doc_targets: Vec<&manifest::TargetDef> =
            pkg_targets.iter().filter(|t| is_doc_target(t)).collect();
        if doc_targets.is_empty() {
            continue;
        }
        let mut scrape_files = Vec::new();
        if let Some(scrape) = &scrape_result {
            for source in pkg_targets
                .iter()
                .filter(|target| can_scrape(target, package, reqs_dev))
            {
                let kind = match source.kind {
                    manifest::TargetKind::Bin => UnitKind::Bin,
                    manifest::TargetKind::Example => UnitKind::Example,
                    manifest::TargetKind::Test => UnitKind::Test,
                    manifest::TargetKind::Bench => UnitKind::Bench,
                    manifest::TargetKind::BuildScript => UnitKind::BuildScript,
                    manifest::TargetKind::Lib => UnitKind::Lib,
                };
                let externs = externs_of(scrape, kind, &source.name);
                let features: Vec<String> = scrape
                    .root_features
                    .get(&(kind, source.name.clone()))
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default();
                if let Some(file) = scrape_example(
                    package,
                    source,
                    &scrape_target_crates,
                    &features,
                    &externs,
                    &deps_dir,
                    &scrape_dir,
                    reporter,
                ) {
                    scrape_files.push(file);
                }
            }
        }

        for target in doc_targets {
            let crate_name = target.name.replace('-', "_");
            let kind = match target.kind {
                manifest::TargetKind::Bin => UnitKind::Bin,
                _ => UnitKind::Lib,
            };
            let externs = externs_of(&result, kind, &target.name);
            let features: Vec<String> = result
                .root_features
                .get(&(kind, target.name.clone()))
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default();
            let edition = target.edition.as_deref().unwrap_or(&package.edition);
            let mut cmd = Command::new("rustdoc");
            cmd.arg(package.manifest_dir.join(&target.path))
                .arg("--crate-name")
                .arg(&crate_name)
                .arg("--edition")
                .arg(edition)
                .arg("-L")
                .arg(format!("dependency={}", display(&deps_dir)))
                .arg("--out-dir")
                .arg(&doc_out);
            if document_private_items {
                cmd.arg("--document-private-items");
            }
            add_features(&mut cmd, &features);
            package_env(&mut cmd, package, &features);
            for lint in &package.lints {
                cmd.arg(lint);
            }
            add_externs(&mut cmd, &externs);
            if !scrape_files.is_empty() {
                // rustdoc matches scraped call sites by metadata hash, so this
                // compilation must use the same one as the rlib the example
                // linked against.
                if let Some(scrape) = &scrape_result
                    && let Some(short) = scraped_metadata_short(scrape, &target.name)
                {
                    cmd.arg("-C").arg(format!("metadata={short}"));
                }
                // rustdoc's scraping support lives behind -Z, which this
                // toolchain unlocks with RUSTC_BOOTSTRAP (same rustdoc binary,
                // same output as on nightly).
                cmd.arg("-Zunstable-options").env("RUSTC_BOOTSTRAP", "1");
                for file in &scrape_files {
                    cmd.arg("--with-examples").arg(file);
                }
            }
            let status = cmd.status().context("running rustdoc")?;
            if !status.success() {
                bail!("rustdoc failed for `{}`", target.name);
            }
            if first_index.is_none() {
                first_index = Some(doc_out.join(&crate_name).join("index.html"));
            }
        }
    }

    if open && let Some(index) = first_index {
        open_docs(&index, &loaded, reporter)?;
    }

    Ok(())
}

/// Metadata hash of the library artifact an example was scraped against.
fn scraped_metadata_short(scrape: &crate::build::BuildResult, target_name: &str) -> Option<String> {
    let wanted = target_name.replace('-', "_");
    for ((kind, _), externs) in &scrape.root_externs {
        if *kind != UnitKind::Example {
            continue;
        }
        for (alias, path) in externs {
            if alias.replace('-', "_") != wanted {
                continue;
            }
            let stem = path.file_stem()?.to_str()?;
            if let Some((_, short)) = stem.rsplit_once('-') {
                return Some(short.to_owned());
            }
        }
    }
    None
}

fn externs_of(
    result: &crate::build::BuildResult,
    kind: UnitKind,
    name: &str,
) -> Vec<(String, PathBuf)> {
    result
        .root_externs
        .get(&(kind, name.to_owned()))
        .cloned()
        .unwrap_or_default()
}

/// The `CARGO_*` environment Cargo exposes to rustc/rustdoc and build scripts.
fn package_env(command: &mut Command, package: &manifest::Package, features: &[String]) {
    let version =
        semver::Version::parse(&package.version).unwrap_or_else(|_| semver::Version::new(0, 0, 0));
    command
        .env("CARGO_MANIFEST_DIR", &package.manifest_dir)
        .env("CARGO_PKG_NAME", &package.name)
        .env("CARGO_PKG_VERSION", version.to_string())
        .env("CARGO_PKG_VERSION_MAJOR", version.major.to_string())
        .env("CARGO_PKG_VERSION_MINOR", version.minor.to_string())
        .env("CARGO_PKG_VERSION_PATCH", version.patch.to_string())
        .env("CARGO_PKG_VERSION_PRE", version.pre.as_str());
    for feature in features {
        command.env(
            format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_")),
            "1",
        );
    }
}

fn add_features(command: &mut Command, features: &[String]) {
    for feature in features {
        command.arg("--cfg").arg(format!("feature=\"{feature}\""));
    }
}

fn add_externs(command: &mut Command, externs: &[(String, PathBuf)]) {
    for (alias, path) in externs {
        command
            .arg("--extern")
            .arg(format!("{}={}", alias.replace('-', "_"), path.display()));
    }
}

fn can_scrape(target: &manifest::TargetDef, package: &manifest::Package, reqs_dev: bool) -> bool {
    match target.doc_scrape_examples {
        Some(false) => false,
        Some(true) => true,
        None => {
            target.kind == manifest::TargetKind::Example
                && (reqs_dev
                    || !package
                        .dependencies
                        .iter()
                        .any(|dep| dep.kind == manifest::DepKind::Dev))
        }
    }
}

/// Compiles an example with rustdoc in scrape mode and returns the file with
/// the recorded call sites.
#[allow(clippy::too_many_arguments)]
fn scrape_example(
    package: &manifest::Package,
    example: &manifest::TargetDef,
    target_crates: &[String],
    features: &[String],
    externs: &[(String, PathBuf)],
    deps_dir: &Path,
    scrape_dir: &Path,
    reporter: &Reporter,
) -> Option<PathBuf> {
    std::fs::create_dir_all(scrape_dir).ok()?;
    let output = scrape_dir.join(format!(
        "{}-{:?}-{}.bin",
        package.name, example.kind, example.name
    ));
    let mut cmd = Command::new("rustdoc");
    cmd.arg(package.manifest_dir.join(&example.path))
        .arg("--crate-name")
        .arg(example.name.replace('-', "_"))
        .arg("--edition")
        .arg(example.edition.as_deref().unwrap_or(&package.edition))
        .arg("-L")
        .arg(format!("dependency={}", deps_dir.display()))
        .arg("-Zunstable-options")
        .arg("--scrape-examples-output-path")
        .arg(&output)
        .env("RUSTC_BOOTSTRAP", "1");
    if example.kind == manifest::TargetKind::Test {
        cmd.arg("--scrape-tests");
    }
    for name in target_crates {
        cmd.arg("--scrape-examples-target-crate").arg(name);
    }
    add_features(&mut cmd, features);
    package_env(&mut cmd, package, features);
    for lint in &package.lints {
        cmd.arg(lint);
    }
    add_externs(&mut cmd, externs);
    match cmd.status() {
        Ok(status) if status.success() => Some(output),
        Ok(_) => {
            reporter.info(&format!(
                "warning: could not scrape examples from `{}`",
                example.name
            ));
            None
        }
        Err(error) => {
            reporter.info(&format!(
                "warning: could not run rustdoc to scrape `{}`: {error}",
                example.name
            ));
            None
        }
    }
}

pub(crate) fn open_docs(index: &Path, loaded: &config::Config, reporter: &Reporter) -> Result<()> {
    let browser = loaded
        .doc
        .browser
        .clone()
        .or_else(|| env::var("BROWSER").ok());
    if let Some(browser) = browser {
        let status = Command::new(browser)
            .arg(index)
            .status()
            .context("opening documentation")?;
        if !status.success() {
            bail!("could not open documentation");
        }
    } else if cfg!(windows) {
        let _ = Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(index)
            .status();
    } else {
        reporter.info(&format!("documentation: {}", display(index)));
    }
    Ok(())
}
