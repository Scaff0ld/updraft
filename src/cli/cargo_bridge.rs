//! Alias expansion and external subcommand dispatch (`updraft-*` / `cargo-*`).

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use clap::CommandFactory;

use crate::config;

use super::Cli;

const BUILTIN_NAMES: &[&str] = &[
    "manifest",
    "store",
    "environment",
    "resolve",
    "generate-lockfile",
    "tree",
    "build",
    "b",
    "check",
    "c",
    "test",
    "t",
    "bench",
    "run",
    "r",
    "doc",
    "d",
    "fetch",
    "metadata",
    "locate-project",
    "read-manifest",
    "info",
    "pkgid",
    "verify-project",
    "config",
    "add",
    "remove",
    "rm",
    "update",
    "clean",
    "daemon",
    "daemon-stop",
    "gc",
    "version",
    "clippy",
    "fmt",
    "fix",
    "miri",
    "init",
    "new",
    "install",
    "uninstall",
    "login",
    "logout",
    "owner",
    "publish",
    "search",
    "yank",
    "package",
    "vendor",
    "report",
    "rustc",
    "rustdoc",
    "git-checkout",
    "help",
    "h",
];

/// Expands user-defined `[alias]` entries before clap parses the CLI.
pub fn expand_aliases(raw: Vec<OsString>) -> Result<Vec<OsString>> {
    if raw.len() <= 1 {
        return Ok(raw);
    }

    let mut dir = PathBuf::from(".");
    let mut config_overrides = Vec::new();
    let mut idx = 1usize;
    while idx < raw.len() {
        let s = raw[idx].to_string_lossy();
        if s == "--" {
            return Ok(raw);
        }
        if s == "-C" || s == "--directory" {
            if let Some(val) = raw.get(idx + 1) {
                dir = PathBuf::from(val);
                idx += 2;
                continue;
            }
        } else if let Some(val) = s.strip_prefix("--directory=") {
            dir = PathBuf::from(val);
            idx += 1;
            continue;
        } else if s == "--config" {
            if let Some(val) = raw.get(idx + 1) {
                config_overrides.push(val.to_string_lossy().into_owned());
                idx += 2;
                continue;
            }
        } else if let Some(val) = s.strip_prefix("--config=") {
            config_overrides.push(val.to_owned());
            idx += 1;
            continue;
        } else if s == "--color" || s == "--explain" {
            idx += 2;
            continue;
        } else if s.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }

    if idx >= raw.len() {
        return Ok(raw);
    }

    if !config_overrides.is_empty() {
        config::set_overrides(&config_overrides);
    }
    let loaded = config::load(&dir).unwrap_or_default();
    if loaded.alias.is_empty() {
        return Ok(raw);
    }

    let mut out = raw;
    let mut visited = Vec::new();
    loop {
        if idx >= out.len() {
            break;
        }
        let cmd = out[idx].to_string_lossy().into_owned();
        if BUILTIN_NAMES.contains(&cmd.as_str()) {
            break;
        }
        let Some(alias_val) = loaded.alias.get(&cmd) else {
            break;
        };
        let expansion = alias_val.args();
        if expansion.is_empty() {
            bail!("subcommand is required, but `alias.{cmd}` is empty");
        }
        if visited.contains(&cmd) {
            bail!(
                "alias `{}` has recursive definition: {} -> {cmd}",
                visited[0],
                visited.join(" -> ")
            );
        }
        visited.push(cmd);

        let mut next = Vec::with_capacity(out.len() + expansion.len());
        next.extend_from_slice(&out[..idx]);
        for part in expansion {
            next.push(OsString::from(part));
        }
        next.extend_from_slice(&out[idx + 1..]);
        out = next;

        // Advance idx past any leading global flags injected by the alias itself.
        while idx < out.len() {
            let s = out[idx].to_string_lossy();
            if s == "--color"
                || s == "--explain"
                || s == "--config"
                || s == "-C"
                || s == "--directory"
            {
                idx += 2;
            } else if s.starts_with('-') {
                idx += 1;
            } else {
                break;
            }
        }
    }

    Ok(out)
}

/// Prints installed built-in, alias, and external subcommands (`updraft --list`).
pub fn print_command_list(verbose: u8) {
    println!("Installed Commands:");
    let mut entries: BTreeMap<String, String> = BTreeMap::new();

    for path in search_external_paths() {
        if let Ok(read) = std::fs::read_dir(&path) {
            for entry in read.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let name = stem
                    .strip_prefix("updraft-")
                    .or_else(|| stem.strip_prefix("cargo-"));
                if let Some(name) = name
                    && !BUILTIN_NAMES.contains(&name)
                {
                    let desc = if verbose > 0 {
                        p.display().to_string()
                    } else {
                        String::new()
                    };
                    entries.entry(name.to_owned()).or_insert(desc);
                }
            }
        }
    }

    let cmd = Cli::command();
    for sub in cmd.get_subcommands() {
        let name = sub.get_name();
        if name == "external" {
            continue;
        }
        let about = sub.get_about().map(|s| s.to_string()).unwrap_or_default();
        let first_line = about.lines().next().unwrap_or("").to_owned();
        entries.insert(name.to_owned(), first_line);
        for alias in sub.get_visible_aliases() {
            entries.insert(alias.to_owned(), format!("alias: {name}"));
        }
    }

    if let Ok(loaded) = config::load(Path::new(".")) {
        for (name, val) in loaded.alias {
            if !BUILTIN_NAMES.contains(&name.as_str()) {
                entries.insert(name, format!("alias: {}", val.args().join(" ")));
            }
        }
    }

    for (name, desc) in entries {
        if desc.is_empty() {
            println!("    {name}");
        } else {
            println!("    {name:<20} {desc}");
        }
    }
}

/// Executes an external `updraft-<cmd>` or `cargo-<cmd>` binary if found.
pub fn run_external_subcommand(args: &[OsString]) -> Result<()> {
    let Some(cmd_os) = args.first() else {
        bail!("no subcommand provided");
    };
    let cmd = cmd_os.to_string_lossy();
    let Some(exe) = find_external_executable(&cmd) else {
        bail!(
            "no such command: `{cmd}`\n\nhelp: view all installed commands with `updraft --list`"
        );
    };
    let mut proc = Command::new(&exe);
    proc.arg(cmd_os);
    proc.args(&args[1..]);
    let status = proc
        .status()
        .with_context(|| format!("executing external command `{}`", exe.display()))?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn search_external_paths() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    dirs.push(config::home_dir().join("bin"));
    if let Some(cargo_home) = env::var_os("CARGO_HOME") {
        dirs.push(PathBuf::from(cargo_home).join("bin"));
    } else if let Some(home) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        dirs.push(PathBuf::from(home).join(".cargo").join("bin"));
    }
    if let Some(path_var) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path_var));
    }
    dirs
}

fn find_external_executable(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat", ""]
    } else {
        &[""]
    };
    for dir in search_external_paths() {
        for prefix in ["updraft-", "cargo-"] {
            for ext in exts {
                let candidate = dir.join(format!("{prefix}{name}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[derive(Default, Clone, Copy)]
pub struct GlobalFlags<'a> {
    pub quiet: bool,
    pub verbose: u8,
    pub color: Option<&'a str>,
    pub locked: bool,
    pub offline: bool,
    pub frozen: bool,
}
