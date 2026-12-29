use std::path::Path;

use anyhow::{Result, anyhow};

use crate::manifest;

mod pipeline;
mod resolution;
mod targets;

pub(crate) use pipeline::*;
pub(crate) use resolution::*;
pub(crate) use targets::*;

pub(crate) fn display(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

pub(crate) fn kind(k: manifest::DepKind) -> &'static str {
    match k {
        manifest::DepKind::Normal => "deps",
        manifest::DepKind::Build => "build",
        manifest::DepKind::Dev => "dev",
    }
}

pub(crate) fn set_env(key: &str, value: impl AsRef<std::ffi::OsStr>) {
    unsafe { std::env::set_var(key, value) }
}

/// Inputs that affect resolution, shared by `resolve` and `build` so both
/// derive the same key for the cached `Resolve`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolution_extras(
    features: &[String],
    all_features: bool,
    no_default_features: bool,
    packages: &[String],
    workspace: bool,
    exclude: &[String],
    target: Option<&str>,
    locked: bool,
    frozen: bool,
    ignore_rust_version: bool,
    incompatible_rust_versions: Option<&str>,
    patches: &str,
    index: &str,
) -> String {
    format!(
        "features={features:?}|all={all_features}|no-default={no_default_features}|packages={packages:?}|workspace={workspace}|exclude={exclude:?}|target={target:?}|locked={locked}|frozen={frozen}|ignore-rust-version={ignore_rust_version}|incompatible={incompatible_rust_versions:?}|patches={patches}|index={index}"
    )
}

pub(crate) fn infer_crate_name(start: &Path) -> Result<String> {
    let ws = manifest::load_workspace(start)?;
    ws.packages
        .first()
        .map(|p| p.name.clone())
        .ok_or_else(|| anyhow!("no package found in `{}`", display(start)))
}
