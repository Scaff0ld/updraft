//! `updraft fix`: applies rustc's machine-applicable suggestions (see
//! [`crate::fix`]) after the same safety checks `cargo fix` performs.

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use toml_edit::{DocumentMut, Item};

use crate::cli::Cmd;
use crate::fix::{FixOptions, next_edition};
use crate::{graph, manifest, store};

use super::Cx;
use super::shared::*;

pub(crate) fn run(cx: &Cx, command: Cmd) -> Result<()> {
    let globals = cx.globals;
    let reporter = &cx.reporter;
    let Cmd::Fix {
        path,
        edition,
        edition_idioms,
        broken_code,
        allow_dirty,
        allow_staged,
        allow_no_vcs,
        release,
        targets,
        common,
        args: _,
    } = command
    else {
        unreachable!("`Fix` is dispatched by its own variant")
    };

    check_version_control(allow_dirty, allow_staged || allow_dirty, allow_no_vcs)?;

    let start = common
        .manifest_path
        .clone()
        .or_else(|| path.clone())
        .unwrap_or_else(|| PathBuf::from("."));
    let workspace = manifest::load_workspace(&start)?;
    let selected = select_workspace_packages(
        &workspace,
        &common.package,
        common.workspace,
        &common.exclude,
    )?;

    if edition {
        migrate_manifests(&workspace, &selected)?;
    }

    // Unlike other commands, `fix` defaults to every target so as much code
    // as possible gets fixed.
    let (mut selection, filter) = selection_from_build_args(&targets);
    if !has_any_target_flag(&targets) {
        selection = graph::TargetSelection::all();
    }

    let mut protected = Vec::new();
    if let Ok(store) = store::Store::open() {
        protected.push(store.root().to_path_buf());
    }
    if let Some(sysroot) = rustc_sysroot() {
        protected.push(sysroot);
    }
    crate::fix::activate(FixOptions {
        broken_code,
        edition,
        idioms: edition_idioms,
        packages: selected
            .iter()
            .map(|package| package.name.clone())
            .collect(),
        protected,
    });
    // Every unit has to be compiled again to collect its suggestions.
    unsafe { env::set_var("UPDRAFT_NO_CACHE", "1") };

    let settings = settings_from_common(&common, release, true, globals);
    let (profile, _) = build_project(path, &settings, selection, &filter, reporter)?;
    reporter.finish(&profile);
    Ok(())
}

fn rustc_sysroot() -> Option<PathBuf> {
    let driver = env::var("UPDRAFT_RUSTC").unwrap_or_else(|_| "rustc".into());
    let output = Command::new(driver)
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_owned()))
}

fn existing_vcs_repo(dir: &Path) -> bool {
    dir.ancestors().any(|ancestor| {
        [".git", ".hg", ".pijul", ".fossil"]
            .iter()
            .any(|name| ancestor.join(name).exists())
    })
}

fn check_version_control(allow_dirty: bool, allow_staged: bool, allow_no_vcs: bool) -> Result<()> {
    if allow_no_vcs {
        return Ok(());
    }
    let cwd = env::current_dir()?;
    if !existing_vcs_repo(&cwd) {
        bail!(
            "no VCS found for this package and `updraft fix` can potentially perform destructive changes; if you'd like to suppress this error pass `--allow-no-vcs`"
        );
    }
    if allow_dirty && allow_staged {
        return Ok(());
    }

    let (mut dirty, mut staged) = git_dirty_and_staged_files(&cwd);
    if allow_dirty {
        dirty.clear();
    }
    if allow_staged {
        staged.clear();
    }
    if dirty.is_empty() && staged.is_empty() {
        return Ok(());
    }

    let mut files_list = String::new();
    for file in dirty {
        files_list.push_str(&format!("  * {file} (dirty)\n"));
    }
    for file in staged {
        files_list.push_str(&format!("  * {file} (staged)\n"));
    }
    bail!(
        "the working directory of this package has uncommitted changes, and `updraft fix` can potentially perform destructive changes; if you'd like to suppress this error pass `--allow-dirty`, or commit the changes to these files:\n\n{files_list}"
    );
}

/// Dirty and staged files of the git repository containing `dir`.
fn git_dirty_and_staged_files(dir: &Path) -> (Vec<String>, Vec<String>) {
    let output = Command::new("git")
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .current_dir(dir)
        .output();
    let Ok(output) = output else {
        return Default::default();
    };
    if !output.status.success() {
        return Default::default();
    }
    let mut dirty = BTreeSet::new();
    let mut staged = BTreeSet::new();
    let mut tokens = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|t| !t.is_empty());
    while let Some(token) = tokens.next() {
        let text = String::from_utf8_lossy(token).into_owned();
        if text.len() < 4 {
            continue;
        }
        let (x, y) = (text.as_bytes()[0], text.as_bytes()[1]);
        let path = text[3..].to_owned();
        if x == b'R' || x == b'C' {
            tokens.next(); // original path of the rename/copy
        }
        if x == b'!' {
            continue;
        }
        if (x == b'?' && y == b'?') || (y != b' ' && y != b'!') {
            dirty.insert(path);
        } else if x != b' ' && x != b'?' {
            staged.insert(path);
        }
    }
    staged.retain(|path| !dirty.contains(path));
    (dirty.into_iter().collect(), staged.into_iter().collect())
}

fn migrate_manifests(
    workspace: &manifest::Workspace,
    packages: &[&manifest::Package],
) -> Result<()> {
    let ws_doc: Option<DocumentMut> = fs::read_to_string(workspace.root.join("Cargo.toml"))
        .ok()
        .and_then(|text| text.parse().ok());

    for package in packages {
        let existing = package.edition.as_str();
        let prepare_for = next_edition(existing);
        if existing == prepare_for {
            continue;
        }
        let manifest_path = package.manifest_dir.join("Cargo.toml");
        let file = manifest_path
            .strip_prefix(&workspace.root)
            .unwrap_or(&manifest_path)
            .display()
            .to_string();
        eprintln!("Migrating {file} from {existing} edition to {prepare_for}");

        let text = fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed to read `{}`", manifest_path.display()))?;
        let mut doc: DocumentMut = text.parse()?;
        let mut fixes = 0;
        if prepare_for >= "2024" {
            let root = doc.as_table_mut();
            if let Some(workspace_table) = root
                .get_mut("workspace")
                .and_then(|table| table.as_table_like_mut())
            {
                fixes += rename_dep_fields_2024(workspace_table, "dependencies");
            }
            fixes += rename_table(root, "project", "package");
            if let Some(lib) = root.get_mut("lib").and_then(|t| t.as_table_like_mut()) {
                fixes += rename_target_fields_2024(lib);
            }
            for kind in ["bin", "example", "test", "bench"] {
                fixes += rename_array_of_target_fields_2024(root, kind);
            }
            for (old, new) in [
                ("dependencies", "dependencies"),
                ("dev_dependencies", "dev-dependencies"),
                ("build_dependencies", "build-dependencies"),
            ] {
                fixes += rename_table(root, old, new);
                fixes += rename_dep_fields_2024(root, new);
                fixes += remove_ignored_default_features_2024(root, new, ws_doc.as_ref());
            }
            if let Some(targets) = root.get_mut("target").and_then(|t| t.as_table_like_mut()) {
                for (_, target) in targets.iter_mut() {
                    let Some(target) = target.as_table_like_mut() else {
                        continue;
                    };
                    for (old, new) in [
                        ("dependencies", "dependencies"),
                        ("dev_dependencies", "dev-dependencies"),
                        ("build_dependencies", "build-dependencies"),
                    ] {
                        fixes += rename_table(target, old, new);
                        fixes += rename_dep_fields_2024(target, new);
                        fixes += remove_ignored_default_features_2024(target, new, ws_doc.as_ref());
                    }
                }
            }
        }
        if fixes > 0 {
            let noun = if fixes == 1 { "fix" } else { "fixes" };
            eprintln!("Fixed {file} ({fixes} {noun})");
            fs::write(&manifest_path, doc.to_string())
                .with_context(|| format!("failed to write `{}`", manifest_path.display()))?;
        }
    }
    Ok(())
}

fn rename_table(parent: &mut dyn toml_edit::TableLike, old: &str, new: &str) -> usize {
    if old == new {
        return 0;
    }
    let Some(old_key) = parent.key(old).cloned() else {
        return 0;
    };
    let value = parent.remove(old).expect("returned early");
    if !parent.contains_key(new) {
        parent.insert(new, value);
        if let Some(mut new_key) = parent.key_mut(new) {
            *new_key.dotted_decor_mut() = old_key.dotted_decor().clone();
            *new_key.leaf_decor_mut() = old_key.leaf_decor().clone();
        }
    }
    1
}

fn rename_target_fields_2024(target: &mut dyn toml_edit::TableLike) -> usize {
    rename_table(target, "crate_type", "crate-type")
        + rename_table(target, "proc_macro", "proc-macro")
}

fn rename_array_of_target_fields_2024(root: &mut dyn toml_edit::TableLike, kind: &str) -> usize {
    let mut fixes = 0;
    if let Some(array) = root
        .get_mut(kind)
        .and_then(|item| item.as_array_of_tables_mut())
    {
        for target in array.iter_mut() {
            fixes += rename_target_fields_2024(target);
        }
    }
    fixes
}

fn rename_dep_fields_2024(parent: &mut dyn toml_edit::TableLike, dep_kind: &str) -> usize {
    let mut fixes = 0;
    if let Some(deps) = parent
        .get_mut(dep_kind)
        .and_then(|item| item.as_table_like_mut())
    {
        for (_, dep) in deps.iter_mut() {
            if let Some(dep) = dep.as_table_like_mut() {
                fixes += rename_table(dep, "default_features", "default-features");
            }
        }
    }
    fixes
}

/// `default-features = false` next to `workspace = true` is ignored in 2024
/// (the workspace decides), so it is dropped.
fn remove_ignored_default_features_2024(
    parent: &mut dyn toml_edit::TableLike,
    dep_kind: &str,
    ws_doc: Option<&DocumentMut>,
) -> usize {
    let Some(ws_doc) = ws_doc else {
        return 0;
    };
    let mut fixes = 0;
    if let Some(deps) = parent
        .get_mut(dep_kind)
        .and_then(|item| item.as_table_like_mut())
    {
        for (name, dep) in deps.iter_mut() {
            let name: &str = &name;
            let Some(dep) = dep.as_table_like_mut() else {
                continue;
            };
            let ws_disables = ws_doc
                .get("workspace")
                .and_then(|w| w.get("dependencies"))
                .and_then(|d| d.get(name))
                .and_then(|d| d.get("default-features"))
                .and_then(Item::as_bool)
                == Some(false);
            if ws_disables {
                continue;
            }
            let inherits = dep.get("workspace").and_then(Item::as_bool) == Some(true);
            let disabled = dep.get("default-features").and_then(Item::as_bool) == Some(false);
            if inherits && disabled {
                dep.remove("default-features");
                fixes += 1;
            }
        }
    }
    fixes
}
