//! `updraft fix`: applies the machine-applicable suggestions rustc emits.
//!
//! Workspace units are compiled with JSON diagnostics; the suggestions are
//! applied with `rustfix`, then rustc is run again to check that the result
//! still compiles (otherwise the change is reverted, unless `--broken-code`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Output},
    sync::{Mutex, OnceLock},
};

use anyhow::{Context, Result, bail};
use rustfix::{CodeFix, Filter, diagnostics::Diagnostic};
use serde_json::Value;

use crate::report::Reporter;

#[derive(Debug, Clone)]
pub struct FixOptions {
    pub broken_code: bool,
    pub edition: bool,
    pub idioms: bool,
    pub packages: BTreeSet<String>,
    pub protected: Vec<PathBuf>,
}

static ACTIVE: OnceLock<FixOptions> = OnceLock::new();
/// One fix at a time: units may share source files.
static LOCK: Mutex<()> = Mutex::new(());
static SEEN_MESSAGES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub fn activate(options: FixOptions) {
    let _ = ACTIVE.set(options);
}

pub fn active() -> Option<&'static FixOptions> {
    ACTIVE.get()
}

fn once(message: String) -> bool {
    SEEN_MESSAGES.lock().unwrap().insert(message)
}

pub fn next_edition(edition: &str) -> &'static str {
    match edition {
        "2015" => "2018",
        "2018" => "2021",
        _ => "2024",
    }
}

fn previous_edition(edition: &str) -> &'static str {
    match edition {
        "2018" => "2015",
        "2021" => "2018",
        _ => "2021",
    }
}

fn clone_command(base: &Command) -> Command {
    let mut command = Command::new(base.get_program());
    command.args(base.get_args());
    for (key, value) in base.get_envs() {
        match value {
            Some(value) => {
                command.env(key, value);
            }
            None => {
                command.env_remove(key);
            }
        }
    }
    if let Some(dir) = base.get_current_dir() {
        command.current_dir(dir);
    }
    command
}

struct FixedFile {
    errors_applying_fixes: Vec<String>,
    fixes_applied: u32,
    original_code: String,
}

/// Prints rustc's rendered diagnostics (and anything that is not JSON).
fn emit_output(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines().filter(|line| !line.is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => {
                if let Some(rendered) = value.get("rendered").and_then(Value::as_str) {
                    eprint!("{rendered}");
                }
            }
            Err(_) => eprintln!("{line}"),
        }
    }
    let _ = std::io::stdout().write_all(&output.stdout);
}

fn display_path(path: &str) -> String {
    let path = Path::new(path);
    std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(cwd).ok().map(Path::to_path_buf))
        .unwrap_or_else(|| path.to_path_buf())
        .display()
        .to_string()
}

/// Compiles one workspace unit applying every suggestion it can.
/// `base` is the exact rustc invocation the build would have run.
pub fn fix_unit(
    crate_name: &str,
    edition: &str,
    src_path: &Path,
    base: &Command,
    options: &FixOptions,
    reporter: &Reporter,
) -> Result<()> {
    let _lock = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let file = display_path(&src_path.display().to_string());

    // `--edition`: which edition are we preparing for?
    let prepare_for = options.edition.then(|| next_edition(edition));
    let mut can_run = true;
    match prepare_for {
        Some(to) if to == edition => {
            let message = format!(
                "`{file}` is already on the latest edition ({to}), unable to migrate further"
            );
            if once(format!("latest:{message}")) {
                let long = once(format!("latest-long:{to}"));
                if long {
                    eprintln!(
                        "warning: {message}\n\nIf you are trying to migrate from the previous edition ({prev}), the\nprocess requires following these steps:\n\n1. Start with `edition = \"{prev}\"` in `Cargo.toml`\n2. Run `updraft fix --edition`\n3. Modify `Cargo.toml` to set `edition = \"{to}\"`\n4. Run `updraft build` or `updraft test` to verify the fixes worked\n\nMore details may be found at\nhttps://doc.rust-lang.org/edition-guide/editions/transitioning-an-existing-project-to-a-new-edition.html\n",
                        prev = previous_edition(to),
                    );
                } else {
                    eprintln!("warning: {message}");
                }
            }
            can_run = false;
        }
        Some(to) => {
            if once(format!("migrating:{file}:{edition}:{to}")) {
                reporter.info(&format!("Migrating {file} from {edition} edition to {to}"));
            }
        }
        None => reporter.detail(&format!("Fixing {file}")),
    }

    let ansi = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let build_command = |extra: bool| {
        let mut command = clone_command(base);
        if extra {
            command.arg("--error-format=json");
            if ansi {
                command.arg("--json=diagnostic-rendered-ansi");
            }
            if prepare_for.is_some() {
                command.arg("--cap-lints=allow");
            } else {
                command.arg("--cap-lints=warn");
            }
            if options.idioms && edition == "2018" {
                command.arg("-Wrust-2018-idioms");
            }
            if let Some(to) = prepare_for
                && to != "2015"
            {
                command.arg(format!("--force-warn=rust-{to}-compatibility"));
            }
        }
        command
    };

    if !can_run {
        // Still compile once so artifacts exist and diagnostics are shown.
        let status = build_command(false)
            .status()
            .with_context(|| format!("running rustc for {crate_name}"))?;
        if !status.success() {
            bail!("rustc failed for {crate_name}");
        }
        return Ok(());
    }

    let max_iterations: usize = std::env::var("UPDRAFT_FIX_MAX_RETRIES")
        .or_else(|_| std::env::var("CARGO_FIX_MAX_RETRIES"))
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4);

    let mut files: BTreeMap<String, FixedFile> = BTreeMap::new();
    let mut first_output: Option<Output> = None;
    let mut last_output;
    let mut last_made_changes;
    let mut iteration = 0;
    loop {
        for file in files.values_mut() {
            file.errors_applying_fixes.clear();
        }
        (last_output, last_made_changes) =
            rustfix_and_fix(&mut files, &build_command(true), options)?;
        if iteration == 0 {
            first_output = Some(clone_output(&last_output));
        }
        let progress_yet_to_be_made = last_made_changes
            && files
                .values()
                .any(|file| !file.errors_applying_fixes.is_empty());
        if !progress_yet_to_be_made {
            break;
        }
        iteration += 1;
        if iteration >= max_iterations {
            break;
        }
    }
    if last_made_changes {
        last_output = build_command(true)
            .output()
            .with_context(|| format!("running rustc for {crate_name}"))?;
    }
    let first_output = first_output.expect("at least one iteration");

    for (path, file) in files.iter_mut() {
        for message in file.errors_applying_fixes.drain(..) {
            eprintln!(
                "error: error applying suggestions\n  --> {}\n   = cause: {message}\nhelp: to report this as a bug, open an issue at https://github.com/rust-lang/rust/issues, quoting the full output of this command\nhelp: to possibly apply more fixes, pass in the `--broken-code` flag",
                display_path(path)
            );
        }
    }

    if last_output.status.success() {
        for (path, file) in &files {
            let noun = if file.fixes_applied == 1 {
                "fix"
            } else {
                "fixes"
            };
            reporter.info(&format!(
                "Fixed {} ({} {noun})",
                display_path(path),
                file.fixes_applied
            ));
        }
        emit_output(&last_output);
        return Ok(());
    }

    // rustc failed on the last run: back everything out unless asked not to.
    if !options.broken_code {
        for (path, file) in &files {
            fs::write(path, &file.original_code)
                .with_context(|| format!("failed to revert `{path}`"))?;
        }
    }

    if files.is_empty() {
        // Nothing to fix: this is the user's own compile error.
        emit_output(&last_output);
        bail!("rustc failed for {crate_name}");
    }

    log_failed_fix(crate_name, &last_output.stderr, last_output.status);
    emit_output(&first_output);
    if first_output.status.success() {
        // The original code was fine: failing to fix it is only a warning.
        // Rebuild once so the artifacts match the (reverted) sources.
        let status = build_command(false)
            .status()
            .with_context(|| format!("running rustc for {crate_name}"))?;
        if !status.success() {
            bail!("rustc failed for {crate_name}");
        }
        return Ok(());
    }
    bail!("rustc failed for {crate_name}");
}

fn clone_output(output: &Output) -> Output {
    Output {
        status: output.status,
        stdout: output.stdout.clone(),
        stderr: output.stderr.clone(),
    }
}

fn log_failed_fix(crate_name: &str, stderr: &[u8], status: ExitStatus) {
    let stderr = String::from_utf8_lossy(stderr);
    let mut files = BTreeSet::new();
    let mut errors = Vec::new();
    for diagnostic in stderr
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Diagnostic>(line).ok())
    {
        errors.push(diagnostic.rendered.unwrap_or(diagnostic.message));
        for span in diagnostic.spans {
            files.insert(span.file_name);
        }
    }
    errors.extend(
        stderr
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('{'))
            .map(str::to_owned),
    );
    eprintln!("error: errors present after applying fixes to crate `{crate_name}`");
    for file in files {
        eprintln!("  --> {}", display_path(&file));
    }
    if !errors.is_empty() {
        eprintln!("   = cause: {}", errors.join("\n").trim());
    }
    if status.code().is_none() {
        eprintln!("   = cause: rustc exited abnormally: {status}");
    }
    eprintln!(
        "help: to report this as a bug, open an issue at https://github.com/rust-lang/rust/issues, quoting the full output of this command\nhelp: to possibly apply more fixes, pass in the `--broken-code` flag\nnote: original diagnostics will follow:"
    );
}

/// One round: run rustc, apply the suggestions it printed. Returns rustc's
/// output and whether any file changed.
fn rustfix_and_fix(
    files: &mut BTreeMap<String, FixedFile>,
    command: &Command,
    options: &FixOptions,
) -> Result<(Output, bool)> {
    let output = clone_command(command)
        .output()
        .context("failed to run rustc")?;

    // Do not make already broken code worse.
    if !output.status.success() && !options.broken_code {
        return Ok((output, false));
    }

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let only = std::collections::HashSet::new();
    let suggestions = stderr
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Diagnostic>(line).ok())
        .filter_map(|diagnostic| {
            rustfix::collect_suggestions(&diagnostic, &only, Filter::MachineApplicableOnly)
        });

    let mut by_file: BTreeMap<String, Vec<rustfix::Suggestion>> = BTreeMap::new();
    for suggestion in suggestions {
        let names: Vec<&String> = suggestion
            .solutions
            .iter()
            .flat_map(|solution| solution.replacements.iter())
            .map(|replacement| &replacement.snippet.file_name)
            .collect();
        let Some(first) = names.first().map(|name| (*name).clone()) else {
            continue;
        };
        let path = Path::new(&first);
        if options.protected.iter().any(|dir| path.starts_with(dir)) {
            continue;
        }
        if !names.iter().all(|name| **name == first) {
            continue;
        }
        by_file.entry(first).or_default().push(suggestion);
    }

    let mut made_changes = false;
    for (file, suggestions) in by_file {
        let Ok(code) = fs::read_to_string(&file) else {
            continue;
        };
        let fixed_file = files.entry(file.clone()).or_insert_with(|| FixedFile {
            errors_applying_fixes: Vec::new(),
            fixes_applied: 0,
            original_code: code.clone(),
        });
        let mut fixed = CodeFix::new(&code);
        for suggestion in suggestions.iter().rev() {
            match fixed.apply(suggestion) {
                Ok(()) => fixed_file.fixes_applied += 1,
                Err(rustfix::Error::AlreadyReplaced {
                    is_identical: true, ..
                }) => continue,
                Err(error) => fixed_file.errors_applying_fixes.push(error.to_string()),
            }
        }
        if fixed.modified() {
            made_changes = true;
            let new_code = fixed.finish()?;
            fs::write(&file, new_code).with_context(|| format!("failed to write `{file}`"))?;
        }
    }
    Ok((output, made_changes))
}
