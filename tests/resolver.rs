use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use semver::Version;
use updraft::{
    index::{FixtureIndex, IndexDependency, IndexVersion},
    lockfile::{LockedPackage, Lockfile},
    manifest::{DepKind, Dependency, Package, Workspace},
    platform::Platform,
    resolver::{
        DEFAULT_INDEX, FeatureOptions, PackageId, ResolveOptions, resolve, resolve_features,
    },
};

fn platform() -> Platform {
    Platform {
        triple: "x86_64-unknown-linux-gnu".into(),
        arch: "x86_64".into(),
        os: "linux".into(),
        env: "gnu".into(),
        rust_version: Version::new(1, 100, 0),
    }
}

fn dep(name: &str, req: &str) -> IndexDependency {
    IndexDependency {
        name: name.into(),
        req: req.into(),
        features: Vec::new(),
        default_features: true,
        optional: false,
        target: None,
        kind: None,
        package: None,
        path: None,
        git: None,
        rev: None,
        artifact: Vec::new(),
        artifact_lib: false,
        artifact_target: None,
    }
}

fn version(name: &str, vers: &str, deps: Vec<IndexDependency>) -> IndexVersion {
    IndexVersion {
        name: name.into(),
        vers: vers.into(),
        deps,
        cksum: Some(format!("checksum-{name}-{vers}")),
        features: BTreeMap::new(),
        features2: None,
        yanked: false,
        rust_version: None,
    }
}

fn workspace(deps: Vec<Dependency>) -> Workspace {
    let dir = PathBuf::from("/project");
    Workspace {
        root: dir.clone(),
        members: vec![dir.clone()],
        resolver: 1,
        packages: vec![Package {
            name: "app".into(),
            version: "0.1.0".into(),
            edition: "2024".into(),
            rust_version: None,
            manifest_dir: dir,
            dependencies: deps,
            features: BTreeMap::new(),
            lints: Vec::new(),
        }],
    }
}

fn root_dep(name: &str, req: &str) -> Dependency {
    Dependency {
        name: name.into(),
        req: Some(req.into()),
        ..Dependency::default()
    }
}

fn version_of(resolve: &updraft::resolver::Resolve, name: &str) -> Option<Version> {
    resolve
        .nodes
        .values()
        .find(|node| node.id.name == name)
        .map(|node| node.id.version.clone())
}

#[test]
fn unifies_features_across_requesters() {
    let mut a = version("a", "1.0.0", vec![]);
    let mut a_dep = dep("c", "^1");
    a_dep.features = vec!["x".into()];
    a.deps = vec![a_dep];
    let mut b = version("b", "1.0.0", vec![]);
    let mut b_dep = dep("c", "^1");
    b_dep.features = vec!["y".into()];
    b.deps = vec![b_dep];
    let mut c = version("c", "1.3.0", vec![]);
    c.features.insert("x".into(), vec![]);
    c.features.insert("y".into(), vec![]);
    let mut c_new = c.clone();
    c_new.vers = "1.5.0".into();
    c_new.cksum = Some("checksum-c-1.5.0".into());

    let index = FixtureIndex::new(vec![a, b, c, c_new]);
    let ws = workspace(vec![root_dep("a", "1"), root_dep("b", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    assert_eq!(version_of(&resolved, "c"), Some(Version::new(1, 5, 0)));
    let root = resolved
        .nodes
        .values()
        .find(|node| node.id.name == "app")
        .unwrap();
    assert_eq!(root.dependencies.len(), 2);
    let c_node = resolved
        .nodes
        .values()
        .find(|node| node.id.name == "c")
        .unwrap();
    assert!(c_node.features.contains("x"));
    assert!(c_node.features.contains("y"));
    assert!(c_node.features.contains("default"));
}

#[test]
fn prefers_locked_version() {
    let index = FixtureIndex::new(vec![
        version("a", "1.0.0", vec![dep("c", "^1")]),
        version("c", "1.3.0", vec![]),
        version("c", "1.5.0", vec![]),
    ]);
    let mut lock = Lockfile::default();
    lock.packages.insert(
        format!("c 1.3.0 (registry+{DEFAULT_INDEX})"),
        LockedPackage {
            name: "c".into(),
            version: "1.3.0".into(),
            source: format!("registry+{DEFAULT_INDEX}"),
            checksum: None,
            dependencies: BTreeMap::new(),
        },
    );
    let ws = workspace(vec![root_dep("a", "1")]);
    let resolved = resolve(&ws, &index, Some(&lock), &ResolveOptions::new(platform())).unwrap();
    assert_eq!(version_of(&resolved, "c"), Some(Version::new(1, 3, 0)));
}

#[test]
fn allows_incompatible_versions_to_coexist() {
    let mut a_new = version("a", "1.1.0", vec![dep("c", "^1")]);
    a_new.cksum = Some("a-new".into());
    let a_old = version("a", "1.0.0", vec![dep("c", "^2")]);
    let index = FixtureIndex::new(vec![
        a_new,
        a_old,
        version("b", "1.0.0", vec![dep("c", "^2")]),
        version("c", "1.0.0", vec![]),
        version("c", "2.0.0", vec![]),
    ]);
    let ws = workspace(vec![root_dep("a", "1"), root_dep("b", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    assert_eq!(version_of(&resolved, "a"), Some(Version::new(1, 1, 0)));
    let c_versions: Vec<_> = resolved
        .nodes
        .values()
        .filter(|node| node.id.name == "c")
        .map(|node| node.id.version.clone())
        .collect();
    assert_eq!(c_versions.len(), 2);
    assert!(c_versions.contains(&Version::new(1, 0, 0)));
    assert!(c_versions.contains(&Version::new(2, 0, 0)));
}

#[test]
fn backtracks_when_a_candidate_is_unsatisfiable() {
    let mut a_new = version("a", "1.1.0", vec![dep("c", "^3")]);
    a_new.cksum = Some("a-new".into());
    let a_old = version("a", "1.0.0", vec![dep("c", "^2")]);
    let index = FixtureIndex::new(vec![
        a_new,
        a_old,
        version("b", "1.0.0", vec![dep("c", "^2")]),
        version("c", "2.0.0", vec![]),
    ]);
    let ws = workspace(vec![root_dep("a", "1"), root_dep("b", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    assert_eq!(version_of(&resolved, "a"), Some(Version::new(1, 0, 0)));
    assert_eq!(version_of(&resolved, "c"), Some(Version::new(2, 0, 0)));
}

#[test]
fn unifies_semver_compatible_versions() {
    let index = FixtureIndex::new(vec![
        version("a", "1.0.0", vec![dep("c", "=0.14.7")]),
        version("b", "1.0.0", vec![dep("c", "^0.14")]),
        version("c", "0.14.7", vec![]),
        version("c", "0.14.9", vec![]),
    ]);
    let ws = workspace(vec![root_dep("a", "1"), root_dep("b", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    let versions: Vec<_> = resolved
        .nodes
        .values()
        .filter(|node| node.id.name == "c")
        .collect();
    assert_eq!(
        versions.len(),
        1,
        "0.14.x should unify into a single version"
    );
    assert_eq!(versions[0].id.version, Version::new(0, 14, 7));
}

#[test]
fn backtracks_to_unify_when_exact_requirement_arrives_later() {
    let index = FixtureIndex::new(vec![
        version("a", "1.0.0", vec![dep("c", "^0.14")]),
        version("b", "1.0.0", vec![dep("c", "=0.14.7")]),
        version("c", "0.14.7", vec![]),
        version("c", "0.14.9", vec![]),
    ]);
    let ws = workspace(vec![root_dep("a", "1"), root_dep("b", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    let versions: Vec<_> = resolved
        .nodes
        .values()
        .filter(|node| node.id.name == "c")
        .collect();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].id.version, Version::new(0, 14, 7));
}

#[test]
fn skips_optional_dependency_for_another_target() {
    let mut optional = dep("winapi", "0.3");
    optional.optional = true;
    optional.target = Some("cfg(windows)".into());
    let mut a = version("a", "1.0.0", vec![optional]);
    a.features
        .insert("windows-only".into(), vec!["winapi".into()]);
    let index = FixtureIndex::new(vec![a, version("winapi", "0.3.0", vec![])]);
    let mut root = root_dep("a", "1");
    root.features = vec!["windows-only".into()];
    let ws = workspace(vec![root]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    assert!(version_of(&resolved, "winapi").is_none());
}

#[test]
fn skips_yanked_and_too_new_rust() {
    let mut yanked = version("c", "2.0.0", vec![]);
    yanked.yanked = true;
    let mut too_new = version("c", "1.0.0", vec![]);
    too_new.rust_version = Some("1.200.0".into());
    let index = FixtureIndex::new(vec![yanked, too_new, version("c", "0.9.0", vec![])]);
    let ws = workspace(vec![root_dep("c", "*")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    assert_eq!(version_of(&resolved, "c"), Some(Version::new(0, 9, 0)));
}

static NO_PROC_MACROS: BTreeSet<PackageId> = BTreeSet::new();

fn feature_options<'a>(
    resolver: u8,
    has_dev_units: bool,
    platform: &'a Platform,
) -> FeatureOptions<'a> {
    FeatureOptions {
        resolver,
        has_dev_units,
        forced_features: Default::default(),
        all_features: false,
        no_default_features: false,
        platform,
        proc_macros: &NO_PROC_MACROS,
    }
}

#[test]
fn v2_decouples_host_features_from_target_features() {
    let mut shared = version("shared", "1.0.0", vec![]);
    shared.features.insert("default".into(), vec![]);
    shared.features.insert("extra".into(), vec![]);
    let index = FixtureIndex::new(vec![shared]);

    let ws = workspace(vec![
        root_dep("shared", "1"),
        Dependency {
            name: "shared_build".into(),
            req: Some("1".into()),
            package: Some("shared".into()),
            kind: DepKind::Build,
            features: vec!["extra".into()],
            ..Dependency::default()
        },
    ]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    let shared_id = resolved
        .nodes
        .keys()
        .find(|id| id.name == "shared")
        .unwrap()
        .clone();
    // The dependency resolver unifies both requesters.
    assert!(resolved.nodes[&shared_id].features.contains("extra"));

    let platform = platform();
    let narrowed = resolve_features(
        &resolved,
        std::slice::from_ref(&resolved.root),
        &feature_options(2, false, &platform),
    );
    assert!(
        !narrowed
            .features(&shared_id, false)
            .unwrap()
            .contains("extra"),
        "a build-dependency feature leaked into the target namespace"
    );
    assert!(
        narrowed
            .features(&shared_id, true)
            .unwrap()
            .contains("extra")
    );
}

#[test]
fn v2_activates_implicit_optional_dependency_features() {
    let mut bb = version("block-buffer", "1.0.0", vec![]);
    bb.features.insert("default".into(), vec![]);
    let mut optional = dep("block-buffer", "1");
    optional.optional = true;
    let mut digest = version("digest", "1.0.0", vec![optional]);
    digest
        .features
        .insert("default".into(), vec!["core-api".into()]);
    digest
        .features
        .insert("core-api".into(), vec!["block-buffer".into()]);
    let index = FixtureIndex::new(vec![digest, bb]);
    let ws = workspace(vec![root_dep("digest", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    let digest_id = resolved
        .nodes
        .keys()
        .find(|id| id.name == "digest")
        .unwrap()
        .clone();

    let platform = platform();
    let narrowed = resolve_features(
        &resolved,
        std::slice::from_ref(&resolved.root),
        &feature_options(2, true, &platform),
    );
    let features = narrowed.features(&digest_id, false).unwrap();
    assert!(features.contains("core-api"), "{features:?}");
    assert!(
        narrowed.is_dep_activated(&digest_id, false, "block-buffer"),
        "implicit optional dependency was not activated: {features:?}"
    );
}

#[test]
fn v2_only_activates_dev_features_when_dev_units_are_built() {
    let mut devc = version("devc", "1.0.0", vec![]);
    devc.features.insert("default".into(), vec![]);
    devc.features.insert("testonly".into(), vec![]);
    let index = FixtureIndex::new(vec![devc]);
    let ws = workspace(vec![Dependency {
        name: "devc".into(),
        req: Some("1".into()),
        kind: DepKind::Dev,
        features: vec!["testonly".into()],
        ..Dependency::default()
    }]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();
    let dev_id = resolved
        .nodes
        .keys()
        .find(|id| id.name == "devc")
        .unwrap()
        .clone();

    let platform = platform();
    let without_dev = resolve_features(
        &resolved,
        std::slice::from_ref(&resolved.root),
        &feature_options(2, false, &platform),
    );
    // Not activated at all, so there may be no entry for the package.
    assert!(
        without_dev
            .features(&dev_id, false)
            .map(|features| !features.contains("testonly"))
            .unwrap_or(true)
    );
    let with_dev = resolve_features(
        &resolved,
        std::slice::from_ref(&resolved.root),
        &feature_options(2, true, &platform),
    );
    assert!(
        with_dev
            .features(&dev_id, false)
            .unwrap()
            .contains("testonly")
    );
}

#[test]
fn activates_optional_dependency_through_dep_syntax() {
    let mut a = version("a", "1.0.0", vec![]);
    let mut optional = dep("serde_derive", "1");
    optional.optional = true;
    a.deps = vec![optional];
    a.features.insert("default".into(), vec!["std".into()]);
    a.features.insert("std".into(), vec![]);
    a.features
        .insert("derive".into(), vec!["dep:serde_derive".into()]);

    let index = FixtureIndex::new(vec![a, version("serde_derive", "1.0.0", vec![])]);
    let mut root = root_dep("a", "1");
    root.features = vec!["derive".into()];
    let ws = workspace(vec![root]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    assert!(version_of(&resolved, "serde_derive").is_some());
    let a_node = resolved
        .nodes
        .values()
        .find(|node| node.id.name == "a")
        .unwrap();
    assert!(a_node.features.contains("derive"));
    assert!(!a_node.features.contains("serde_derive"));
}

#[test]
fn ignores_dependencies_for_other_targets() {
    let mut windows_only = dep("winapi", "0.3");
    windows_only.target = Some("cfg(windows)".into());
    let index = FixtureIndex::new(vec![
        version("winapi", "0.3.0", vec![]),
        version("cc", "1.0.0", vec![]),
    ]);
    let mut ws = workspace(vec![root_dep("cc", "1")]);
    ws.packages[0].dependencies.push(Dependency {
        name: "winapi".into(),
        req: Some("0.3".into()),
        target: Some("cfg(windows)".into()),
        ..Dependency::default()
    });
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    assert!(version_of(&resolved, "winapi").is_none());
    assert!(version_of(&resolved, "cc").is_some());
}

#[test]
fn keeps_features_behind_unknown_cfg_in_not() {
    // rustix 1.x guards the feature-carrying linux-raw-sys dependency with
    // `not(rustix_use_libc)` and `not(miri)`. Those cfgs are unknown to us;
    // they must not turn into `false` after negation, otherwise `errno`
    // never gets enabled and rustix fails to compile on Linux.
    let mut libc_flavour = dep("sys", "^1");
    libc_flavour.features = vec!["general".into()];
    libc_flavour.target = Some("cfg(all(rustix_use_libc, target_os = \"linux\"))".into());
    let mut raw_flavour = dep("sys", "^1");
    raw_flavour.features = vec!["errno".into()];
    raw_flavour.target =
        Some("cfg(all(not(rustix_use_libc), not(miri), target_os = \"linux\"))".into());

    let mut rustix = version("rustix", "1.0.0", vec![libc_flavour, raw_flavour]);
    rustix.features.insert("std".into(), vec![]);
    let mut sys = version("sys", "1.0.0", vec![]);
    sys.features.insert("errno".into(), vec![]);
    sys.features.insert("general".into(), vec![]);

    let index = FixtureIndex::new(vec![rustix, sys]);
    let ws = workspace(vec![root_dep("rustix", "1")]);
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(platform())).unwrap();

    let sys_node = resolved
        .nodes
        .values()
        .find(|node| node.id.name == "sys")
        .unwrap();
    assert!(
        sys_node.features.contains("errno"),
        "features: {:?}",
        sys_node.features
    );
    assert!(sys_node.features.contains("general"));
}
