//! Conversions between the manifest model and the index model.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::Result;

use crate::{
    index::{IndexDependency, IndexVersion},
    manifest::{DepKind, Dependency},
};

use super::types::{PackageKey, UNRESOLVED};

pub(crate) fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

pub(crate) fn synthetic_version(name: &str, version: &str) -> IndexVersion {
    IndexVersion {
        name: name.to_owned(),
        vers: version.to_owned(),
        deps: Vec::new(),
        cksum: None,
        features: BTreeMap::new(),
        features2: None,
        yanked: false,
        rust_version: None,
    }
}

pub(crate) fn dependency_to_index(dependency: &Dependency) -> IndexDependency {
    IndexDependency {
        name: dependency.name.clone(),
        req: dependency.req.clone().unwrap_or_else(|| "*".into()),
        features: dependency.features.clone(),
        default_features: dependency.uses_default_features(),
        optional: dependency.optional,
        target: dependency.target.clone(),
        kind: Some(
            match dependency.kind {
                DepKind::Normal => "normal",
                DepKind::Build => "build",
                DepKind::Dev => "dev",
            }
            .into(),
        ),
        package: dependency.package.clone(),
        path: dependency
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
        git: dependency.git.clone(),
        rev: dependency.rev.clone(),
        artifact: dependency.artifact.clone(),
        artifact_lib: dependency.artifact_lib,
        artifact_target: dependency.artifact_target.clone(),
    }
}

pub(crate) fn dependency_key(
    dep: &IndexDependency,
    parent_dir: &Path,
) -> Result<(PackageKey, Option<PathBuf>)> {
    if let Some(path) = &dep.path {
        let raw = Path::new(path);
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            parent_dir.join(raw)
        };
        let dir = canonical(&absolute);
        return Ok((PackageKey::Local(dir.clone()), Some(dir)));
    }
    if let Some(url) = &dep.git {
        return Ok((
            PackageKey::Git {
                url: url.clone(),
                rev: dep.rev.clone().unwrap_or_default(),
            },
            None,
        ));
    }
    let name = dep
        .package
        .as_deref()
        .unwrap_or(&dep.name)
        .to_ascii_lowercase();
    Ok((
        PackageKey::Registry {
            name,
            slot: UNRESOLVED,
        },
        None,
    ))
}
