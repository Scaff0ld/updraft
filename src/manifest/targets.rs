//! Targets declared in a manifest: lib, bins, and build script.
//!
//! rustc needs to know which file to compile and whether the library is a proc
//! macro (compiled for the host, not the target). That information is not in the
//! sparse index: the `Cargo.toml` of the already-downloaded crate must be read.

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use toml_edit::{Item, TableLike};

use super::{
    normalize::{discover, infer_path},
    parse::read_doc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    Lib,
    Bin,
    BuildScript,
    Example,
    Test,
    Bench,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDef {
    pub name: String,
    pub kind: TargetKind,
    pub path: PathBuf,
    pub proc_macro: bool,
    pub crate_types: Vec<String>,
    pub required_features: Vec<String>,
    pub edition: Option<String>,
    pub filename: Option<String>,
    pub harness: bool,
    pub test: bool,
    pub bench: bool,
    pub doc: bool,
    pub doctest: bool,
    pub doc_scrape_examples: Option<bool>,
}

impl TargetDef {
    /// Same source with a different kind, for the test/bench units that Cargo
    /// synthesizes from a lib or bin target.
    pub fn derived(&self, kind: TargetKind) -> Self {
        Self {
            name: self.name.clone(),
            kind,
            path: self.path.clone(),
            proc_macro: false,
            crate_types: Vec::new(),
            required_features: Vec::new(),
            edition: self.edition.clone(),
            filename: None,
            harness: self.harness,
            test: false,
            bench: false,
            doc: false,
            doctest: false,
            doc_scrape_examples: None,
        }
    }
}

/// Cargo's defaults: lib and bin are tested/benched/documented.
fn target_flags(kind: TargetKind, table: Option<&dyn TableLike>) -> (bool, bool, bool, bool, bool) {
    let get = |key: &str| {
        table
            .and_then(|table| table.get(key))
            .and_then(Item::as_bool)
    };
    let (test, bench, doc, doctest) = match kind {
        TargetKind::Lib => (true, true, true, true),
        TargetKind::Bin => (true, true, true, false),
        TargetKind::Example => (false, false, false, false),
        TargetKind::Test => (true, false, false, false),
        TargetKind::Bench => (false, true, false, false),
        TargetKind::BuildScript => (false, false, false, false),
    };
    (
        get("harness").unwrap_or(true),
        get("test").unwrap_or(test),
        get("bench").unwrap_or(bench),
        get("doc").unwrap_or(doc),
        get("doctest").unwrap_or(doctest),
    )
}

/// Entries of a `[[section]]` array of tables (the normal TOML spelling) or of
/// an inline `section = [{ ... }]` array. `None` when the section is absent.
fn declared_entries<'a>(
    doc: &'a toml_edit::DocumentMut,
    section: &str,
) -> Option<Vec<&'a dyn toml_edit::TableLike>> {
    let item = doc.get(section)?;
    if let Some(tables) = item.as_array_of_tables() {
        return Some(
            tables
                .iter()
                .map(|t| t as &dyn toml_edit::TableLike)
                .collect(),
        );
    }
    item.as_array().map(|array| {
        array
            .iter()
            .filter_map(|value| {
                value
                    .as_inline_table()
                    .map(|t| t as &dyn toml_edit::TableLike)
            })
            .collect()
    })
}

fn string_array(table: Option<&dyn TableLike>, key: &str) -> Vec<String> {
    table
        .and_then(|table| table.get(key))
        .and_then(Item::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn crate_types(table: Option<&dyn TableLike>) -> Vec<String> {
    let types = string_array(table, "crate-type");
    if types.is_empty() {
        string_array(table, "crate_type")
    } else {
        types
    }
}

fn required_features(table: Option<&dyn TableLike>) -> Vec<String> {
    string_array(table, "required-features")
}

fn edition_of(table: Option<&dyn TableLike>) -> Option<String> {
    table
        .and_then(|table| table.get("edition"))
        .and_then(Item::as_str)
        .map(str::to_owned)
}

/// Adds a target unless one with the same kind and name or path exists. A
/// declared target therefore wins over the auto-discovered one.
fn push_unique(targets: &mut Vec<TargetDef>, target: TargetDef) {
    let duplicate = targets.iter().any(|existing| {
        existing.kind == target.kind
            && (existing.name == target.name || existing.path == target.path)
    });
    if !duplicate {
        targets.push(target);
    }
}

pub fn read_targets(manifest_path: &Path) -> Result<Vec<TargetDef>> {
    let doc = read_doc(manifest_path)?;
    let dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let package_name = doc
        .get("package")
        .and_then(Item::as_table)
        .and_then(|table| table.get("name"))
        .and_then(Item::as_str)
        .ok_or_else(|| anyhow!("{} has no package.name", manifest_path.display()))?;
    let lib_name = package_name.replace('-', "_");
    let auto = |key: &str| {
        doc.get("package")
            .and_then(Item::as_table)
            .and_then(|table| table.get(key))
            .and_then(Item::as_bool)
            .unwrap_or(true)
    };
    let mut targets = Vec::new();

    let lib_table = doc.get("lib").and_then(Item::as_table);
    if lib_table.is_some() || (auto("autolib") && dir.join("src/lib.rs").is_file()) {
        let table = lib_table.map(|table| table as &dyn TableLike);
        let path = table
            .and_then(|table| table.get("path"))
            .and_then(Item::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("src/lib.rs"));
        let name = table
            .and_then(|table| table.get("name"))
            .and_then(Item::as_str)
            .unwrap_or(&lib_name)
            .to_owned();
        let proc_macro = table
            .and_then(|table| table.get("proc-macro"))
            .and_then(Item::as_bool)
            .unwrap_or(false);
        let (harness, test, bench, doc, doctest) = target_flags(TargetKind::Lib, table);
        push_unique(
            &mut targets,
            TargetDef {
                name,
                kind: TargetKind::Lib,
                path,
                proc_macro,
                crate_types: crate_types(table),
                required_features: required_features(table),
                edition: edition_of(table),
                filename: None,
                harness,
                test,
                bench,
                doc,
                doctest,
                doc_scrape_examples: table
                    .and_then(|table| table.get("doc-scrape-examples"))
                    .and_then(Item::as_bool),
            },
        );
    }

    if let Some(bins) = declared_entries(&doc, "bin") {
        for table in bins {
            let name = table
                .get("name")
                .and_then(Item::as_str)
                .unwrap_or(package_name)
                .to_owned();
            let path = table
                .get("path")
                .and_then(Item::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(infer_path(dir, "src/bin", &name, package_name, true))
                });
            let table = Some(table);
            let (harness, test, bench, doc, doctest) = target_flags(TargetKind::Bin, table);
            push_unique(
                &mut targets,
                TargetDef {
                    name,
                    kind: TargetKind::Bin,
                    path,
                    proc_macro: false,
                    crate_types: crate_types(table),
                    required_features: required_features(table),
                    edition: edition_of(table),
                    filename: table
                        .and_then(|table| table.get("filename"))
                        .and_then(Item::as_str)
                        .map(str::to_owned),
                    harness,
                    test,
                    bench,
                    doc,
                    doctest,
                    doc_scrape_examples: table
                        .and_then(|table| table.get("doc-scrape-examples"))
                        .and_then(Item::as_bool),
                },
            );
        }
    }
    if auto("autobins") {
        for (name, path) in discover(dir, "src/bin", package_name, true) {
            let (harness, test, bench, doc, doctest) = target_flags(TargetKind::Bin, None);
            push_unique(
                &mut targets,
                TargetDef {
                    name,
                    kind: TargetKind::Bin,
                    path: PathBuf::from(path),
                    proc_macro: false,
                    crate_types: Vec::new(),
                    required_features: Vec::new(),
                    edition: None,
                    filename: None,
                    harness,
                    test,
                    bench,
                    doc,
                    doctest,
                    doc_scrape_examples: None,
                },
            );
        }
    }

    for (section, default_dir, kind, auto_key) in [
        ("example", "examples", TargetKind::Example, "autoexamples"),
        ("test", "tests", TargetKind::Test, "autotests"),
        ("bench", "benches", TargetKind::Bench, "autobenches"),
    ] {
        if let Some(declared) = declared_entries(&doc, section) {
            for table in declared {
                let name = table
                    .get("name")
                    .and_then(Item::as_str)
                    .unwrap_or(package_name)
                    .to_owned();
                let path = table
                    .get("path")
                    .and_then(Item::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        PathBuf::from(infer_path(dir, default_dir, &name, package_name, false))
                    });
                let table = Some(table);
                let (harness, test, bench, doc, doctest) = target_flags(kind, table);
                push_unique(
                    &mut targets,
                    TargetDef {
                        name,
                        kind,
                        path,
                        proc_macro: false,
                        crate_types: crate_types(table),
                        required_features: required_features(table),
                        edition: edition_of(table),
                        filename: None,
                        harness,
                        test,
                        bench,
                        doc,
                        doctest,
                        doc_scrape_examples: table
                            .and_then(|table| table.get("doc-scrape-examples"))
                            .and_then(Item::as_bool),
                    },
                );
            }
        }
        if auto(auto_key) {
            for (name, path) in discover(dir, default_dir, package_name, false) {
                let (harness, test, bench, doc, doctest) = target_flags(kind, None);
                push_unique(
                    &mut targets,
                    TargetDef {
                        name,
                        kind,
                        path: PathBuf::from(path),
                        proc_macro: false,
                        crate_types: Vec::new(),
                        required_features: Vec::new(),
                        edition: None,
                        filename: None,
                        harness,
                        test,
                        bench,
                        doc,
                        doctest,
                        doc_scrape_examples: None,
                    },
                );
            }
        }
    }

    let build = doc
        .get("package")
        .and_then(Item::as_table)
        .and_then(|table| table.get("build"));
    let build = match build {
        Some(item) => match item.as_str() {
            Some(path) => Some(PathBuf::from(path)),
            // `build = false` disables the build script.
            None if item.as_bool() == Some(false) => None,
            None => (dir.join("build.rs").is_file()).then(|| PathBuf::from("build.rs")),
        },
        None => (dir.join("build.rs").is_file()).then(|| PathBuf::from("build.rs")),
    };
    if let Some(path) = build {
        push_unique(
            &mut targets,
            TargetDef {
                name: "build-script-build".into(),
                kind: TargetKind::BuildScript,
                path,
                proc_macro: false,
                crate_types: Vec::new(),
                required_features: Vec::new(),
                edition: None,
                filename: None,
                harness: true,
                test: false,
                bench: false,
                doc: false,
                doctest: false,
                doc_scrape_examples: None,
            },
        );
    }

    Ok(targets)
}
