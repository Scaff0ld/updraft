//! Manifest validation.
//!
//! These checks run while reading a `Cargo.toml`, before resolution. They are
//! deliberately focused on rules Cargo actually enforces; unused-key warnings
//! and deep lint checks are out of scope.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use toml_edit::{DocumentMut, Item};

/// Rust keywords cannot be crate names
fn is_keyword(name: &str) -> bool {
    [
        "Self", "abstract", "as", "async", "await", "become", "box", "break", "const", "continue",
        "crate", "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "if",
        "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv",
        "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true", "try",
        "type", "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
    ]
    .contains(&name)
}

const STABLE_CARGO_FEATURES: &[&str] = &[
    "alternative-registries",
    "edition",
    "rename-dependency",
    "profile-overrides",
    "default-run",
    "named-profiles",
    "resolver",
    "strip",
    "rust-version",
    "edition2021",
    "workspace-inheritance",
    "edition2024",
    "trim-paths",
];

const UNSTABLE_CARGO_FEATURES: &[&str] = &[
    "test-dummy-unstable",
    "metabuild",
    "public-dependency",
    "per-package-target",
    "codegen-backend",
    // Updraft exposes these Cargo-unstable fields as regular manifest fields.
    "different-binary-name-updraft",
    "different-binary-name",
    "profile-rustflags",
    "open-namespaces",
    "path-bases",
    "unstable-editions",
    "binary-dep-depinfo",
    "bindeps",
    "rustdoc-scrape-examples",
    "doctest-xcompile",
    "features",
    "minimal-versions",
    "all-targets",
    "no-index-update",
    "config-profile",
    "profile-includes",
    "package-workspace",
    "avoid-dev-deps",
];

/// Validates a manifest document (and reports non-fatal warnings).
pub fn validate(
    doc: &DocumentMut,
    warnings: &mut Vec<String>,
    manifest_dir: &std::path::Path,
) -> Result<()> {
    validate_cargo_features(doc, warnings)?;
    validate_package(doc, manifest_dir)?;
    validate_features(doc)?;
    validate_targets(doc)?;
    validate_workspace(doc, warnings)?;
    validate_lints(doc, warnings)?;
    validate_package_extras(doc, warnings)?;
    Ok(())
}

fn validate_lints(doc: &DocumentMut, warnings: &mut Vec<String>) -> Result<()> {
    let Some(lints) = doc.get("lints").and_then(Item::as_table_like) else {
        return Ok(());
    };
    for (tool, configs) in lints.iter() {
        if !matches!(tool, "rust" | "clippy" | "rustdoc" | "cargo") {
            warnings.push(format!(
                "unrecognized lint tool `lints.{tool}`, specifying unrecognized tools \
                 may break in the future.\nsupported tools: cargo, clippy, rust, rustdoc"
            ));
            continue;
        }
        let Some(configs) = configs.as_table_like() else {
            continue;
        };
        for (name, config) in configs.iter() {
            if name.contains('-') {
                warnings.push(format!(
                    "`lints.{tool}.{name}` is deprecated in favor of \
                     `lints.{tool}.{}` and will not work in a future edition",
                    name.replace('-', "_")
                ));
            }
            let level = match config.as_str() {
                Some(level) => Some(level),
                None => config
                    .as_table_like()
                    .and_then(|table| table.get("level"))
                    .and_then(Item::as_str),
            };
            if let Some(level) = level
                && !matches!(level, "allow" | "warn" | "deny" | "forbid")
            {
                bail!("invalid lint level `{level}` for `lints.{tool}.{name}`");
            }
        }
    }
    Ok(())
}

fn validate_package_extras(doc: &DocumentMut, warnings: &mut Vec<String>) -> Result<()> {
    let Some(package) = doc.get("package").and_then(Item::as_table_like) else {
        return Ok(());
    };
    for key in ["default-target", "forced-target", "metabuild"] {
        if package.get(key).is_some() {
            warnings.push(format!(
                "`package.{key}` is not implemented by updraft and will be ignored"
            ));
        }
    }
    Ok(())
}

fn validate_cargo_features(doc: &DocumentMut, warnings: &mut Vec<String>) -> Result<()> {
    let Some(value) = doc.get("cargo-features") else {
        return Ok(());
    };
    let features: Vec<String> = value
        .as_array()
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if value.as_array().is_none() {
        bail!("`cargo-features` must be an array of strings");
    }
    for feature in features {
        if STABLE_CARGO_FEATURES.contains(&feature.as_str()) {
            warnings.push(format!(
                "the cargo feature `{feature}` has been stabilized and no longer needs \
                 to be listed in `cargo-features`"
            ));
        } else if UNSTABLE_CARGO_FEATURES.contains(&feature.as_str()) {
            bail!(
                "the cargo feature `{feature}` requires a nightly version of Cargo, \
                 but this is the `stable` channel\n\
                 See https://doc.rust-lang.org/book/appendix-07-nightly-rust.html \
                 for more information about Rust release channels."
            );
        } else {
            bail!("unknown Cargo.toml feature `{feature}`");
        }
    }
    Ok(())
}

fn validate_package(doc: &DocumentMut, manifest_dir: &std::path::Path) -> Result<()> {
    let Some(package) = doc.get("package").and_then(Item::as_table_like) else {
        return Ok(());
    };
    if let Some(name) = package.get("name").and_then(Item::as_str) {
        if name.is_empty() {
            bail!("package name cannot be empty");
        }
        if name.chars().any(|c| c > '\x7f') {
            bail!("package name cannot contain non-ASCII characters: `{name}`");
        }
        if name
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        {
            bail!(
                "invalid character in package name `{name}`: names can only contain \
                 alphanumeric characters, `-` and `_`"
            );
        }
        if is_keyword(name) {
            bail!("the name `{name}` is a Rust keyword and cannot be used as a package name");
        }
    }
    if let Some(edition) = package.get("edition").and_then(Item::as_str)
        && !matches!(edition, "2015" | "2018" | "2021" | "2024")
    {
        bail!("unsupported edition `{edition}` (expected 2015, 2018, 2021 or 2024)");
    }
    if let Some(links) = package.get("links").and_then(Item::as_str) {
        let has_build = package.get("build").is_some() || manifest_dir.join("build.rs").is_file();
        if !has_build {
            bail!(
                "package specifies that it links to `{links}` but does not have a custom build script"
            );
        }
    }
    if let Some(build) = package.get("build") {
        if let Some(path) = build.as_str() {
            if path.is_empty() || path.ends_with('/') || path.ends_with('\\') {
                bail!("invalid `package.build` file name");
            }
        } else if !matches!(build.as_bool(), Some(false)) {
            bail!("`package.build` must be a string or false");
        }
    }
    Ok(())
}

fn validate_artifact_specs(table: Option<&dyn toml_edit::TableLike>) -> Result<()> {
    let Some(table) = table else { return Ok(()) };
    for (_, item) in table.iter() {
        let Some(t) = item.as_table_like() else {
            continue;
        };
        let specs: Vec<String> = t
            .get("artifact")
            .and_then(Item::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_else(|| {
                t.get("artifact")
                    .and_then(Item::as_str)
                    .map(|s| vec![s.to_owned()])
                    .unwrap_or_default()
            });
        if specs.is_empty() {
            continue;
        }
        let mut all_bins = false;
        let mut named_bins = false;
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for spec in &specs {
            if !matches!(spec.as_str(), "bin" | "cdylib" | "staticlib") && !spec.starts_with("bin:")
            {
                bail!("'{}' is not a valid artifact specifier", spec);
            }
            if spec == "bin" {
                all_bins = true;
            }
            if spec.starts_with("bin:") {
                named_bins = true;
            }
            if !seen.insert(spec) {
                bail!("Found 1 duplicate binary artifact");
            }
        }
        if all_bins && named_bins {
            bail!(
                "Cannot specify both 'bin' and 'bin:<name>' binary artifacts, as 'bin' selects all available binaries."
            );
        }
    }
    Ok(())
}

fn validate_features(doc: &DocumentMut) -> Result<()> {
    // Collect optional dependency names across all sections, including target
    // tables, so `dep:name` can be checked against them.
    let mut optional: BTreeSet<String> = BTreeSet::new();
    let mut declared: BTreeSet<String> = BTreeSet::new();
    let mut collect = |table: Option<&dyn toml_edit::TableLike>| {
        if let Some(table) = table {
            for (name, item) in table.iter() {
                declared.insert(name.to_owned());
                if let Some(t) = item.as_table_like()
                    && t.get("optional").and_then(Item::as_bool) == Some(true)
                {
                    optional.insert(name.to_owned());
                }
            }
        }
    };
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        collect(doc.get(section).and_then(Item::as_table_like));
        validate_artifact_specs(doc.get(section).and_then(Item::as_table_like))?;
    }
    if let Some(target) = doc.get("target").and_then(Item::as_table_like) {
        for (_, item) in target.iter() {
            if let Some(table) = item.as_table_like() {
                for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                    collect(table.get(section).and_then(Item::as_table_like));
                }
            }
        }
    }

    let Some(features) = doc.get("features").and_then(Item::as_table_like) else {
        return Ok(());
    };
    for (name, values) in features.iter() {
        if name.is_empty() {
            bail!("feature names cannot be empty");
        }
        let Some(array) = values.as_array() else {
            continue;
        };
        for value in array.iter().filter_map(|value| value.as_str()) {
            if value.starts_with("dep:") && value[4..].is_empty() {
                bail!("feature `{name}` has an empty `dep:` dependency name");
            }
            if let Some(dep_name) = value.strip_prefix("dep:") {
                if dep_name.is_empty() {
                    bail!("feature `{name}` has an empty `dep:` dependency name");
                }
                if declared.contains(dep_name) && !optional.contains(dep_name) {
                    bail!(
                        "feature `{name}` includes `dep:{dep_name}`, but `{dep_name}` is not an optional dependency\n\
                         A non-optional dependency of the same name is defined; consider adding `optional = true` to its definition."
                    );
                }
            }
        }
    }
    Ok(())
}

fn validate_targets(doc: &DocumentMut) -> Result<()> {
    let mut names: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for section in ["bin", "example", "test", "bench"] {
        let entries = match doc.get(section) {
            Some(item) => item,
            None => continue,
        };
        let tables: Vec<&dyn toml_edit::TableLike> =
            if let Some(array) = entries.as_array_of_tables() {
                array
                    .iter()
                    .map(|table| table as &dyn toml_edit::TableLike)
                    .collect()
            } else if let Some(array) = entries.as_array() {
                array
                    .iter()
                    .filter_map(|value| {
                        value
                            .as_inline_table()
                            .map(|table| table as &dyn toml_edit::TableLike)
                    })
                    .collect()
            } else {
                bail!("`{section}` must be an array of tables");
            };
        for table in tables {
            if let Some(name) = table.get("name").and_then(Item::as_str) {
                if !names.entry(section).or_default().insert(name.to_owned()) {
                    bail!(
                        "found duplicate {section} name {name}, but all {section} targets must have a unique name"
                    );
                }
                if name.is_empty() || name.ends_with('/') || name.ends_with('\\') {
                    bail!("invalid {section} target name `{name}`");
                }
            }
        }
    }
    Ok(())
}

fn validate_workspace(doc: &DocumentMut, warnings: &mut Vec<String>) -> Result<()> {
    let Some(workspace) = doc.get("workspace").and_then(Item::as_table_like) else {
        return Ok(());
    };
    let pointer = doc
        .get("package")
        .and_then(Item::as_table_like)
        .and_then(|package| package.get("workspace"))
        .and_then(Item::as_str);
    let has_members = workspace.get("members").is_some();
    if pointer.is_some() && has_members {
        bail!(
            "cannot configure both `package.workspace` and `[workspace]`, only one can be specified"
        );
    }
    for key in ["members", "exclude", "default-members"] {
        if let Some(value) = workspace.get(key)
            && value.as_array().is_none()
        {
            bail!("`workspace.{key}` must be an array of strings");
        }
    }
    // Cargo warns when a virtual workspace omits `resolver` but a member is
    // on edition 2021+ (which would imply resolver = "2").
    if doc.get("package").is_none()
        && workspace.get("resolver").is_none()
        && workspace
            .get("members")
            .and_then(Item::as_array)
            .is_some_and(|members| !members.is_empty())
    {
        warnings.push(
            "virtual workspace defaulting to `resolver = \"1\"` despite one or more workspace \
             members being on edition 2021 which implies `resolver = \"2\"`"
                .to_owned(),
        );
    }
    Ok(())
}
