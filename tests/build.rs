use std::{fs, path::PathBuf, process::Command};

use semver::Version;
use updraft::{
    build::{BuildOptions, build},
    fetch::Fetcher,
    graph::{CompileMode, TargetSelection, build_graph, build_graph_with},
    index::FixtureIndex,
    manifest::load_workspace,
    platform::Platform,
    report::{Reporter, Verbosity},
    resolver::{ResolveOptions, resolve},
    store::Store,
};

fn reporter() -> Reporter {
    Reporter::new(Verbosity::Quiet)
}

static NEXT_FIXTURE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn fixture() -> PathBuf {
    let id = NEXT_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("updraft-build-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("crates/app/src")).unwrap();
    fs::create_dir_all(dir.join("crates/app/tests")).unwrap();
    fs::create_dir_all(dir.join("crates/app/examples")).unwrap();
    fs::create_dir_all(dir.join("crates/libfoo/src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nlibfoo = { path = \"../libfoo\" }\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/app/src/main.rs"),
        "fn main() { println!(\"{}\", libfoo::greeting()); }\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/app/tests/smoke.rs"),
        "#[test] fn smoke() { assert_eq!(libfoo::greeting(), \"hello from libfoo\"); }\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/app/examples/demo.rs"),
        "fn main() { println!(\"example: {}\", libfoo::greeting()); }\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/libfoo/Cargo.toml"),
        "[package]\nname = \"libfoo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nname = \"libfoo\"\npath = \"src/lib.rs\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("crates/libfoo/src/lib.rs"),
        "pub fn greeting() -> &'static str { \"hello from libfoo\" }\n",
    )
    .unwrap();
    dir
}

fn platform() -> Platform {
    Platform {
        triple: "x86_64-unknown-linux-gnu".into(),
        arch: "x86_64".into(),
        os: "linux".into(),
        env: "gnu".into(),
        rust_version: Version::new(1, 100, 0),
    }
}

#[test]
fn compiles_and_reuses_the_artifact_cache() {
    let dir = fixture();
    let home = dir.join(".updraft-home");
    let store = Store::with_root(home).unwrap();

    let workspace = load_workspace(&dir).unwrap();
    let index = FixtureIndex::new(Vec::new());
    let options = ResolveOptions::new(platform());
    let resolved = resolve(&workspace, &index, None, &options).unwrap();
    let fetcher = Fetcher::new(store.clone(), true, &resolved, reporter());
    let units = build_graph(&resolved, &fetcher, "debug", CompileMode::Build).unwrap();
    assert_eq!(units.units.len(), 2);

    let out_root = dir.join("target/updraft/debug");
    let first = build(
        &units,
        &store,
        &out_root,
        &BuildOptions {
            release: false,
            mode: CompileMode::Build,
            platform: platform(),
            target: None,
            jobs: None,
            env: Default::default(),
            linker: None,
            profile: Default::default(),
            profile_name: "debug".into(),
            build_override: None,
            keep_going: false,
            timings: false,
            future_incompat: false,
            package_profiles: Default::default(),
        },
        &reporter(),
    )
    .unwrap();
    assert_eq!(first.cache_hits, 0);

    let binary = &first.binaries[0];
    assert!(binary.is_file());
    let output = Command::new(binary).output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "hello from libfoo"
    );

    // `clean` removes local artifacts but not the global cache.
    fs::remove_dir_all(&out_root).unwrap();
    let second = build(
        &units,
        &store,
        &out_root,
        &BuildOptions {
            release: false,
            mode: CompileMode::Build,
            platform: platform(),
            target: None,
            jobs: None,
            env: Default::default(),
            linker: None,
            profile: Default::default(),
            profile_name: "debug".into(),
            build_override: None,
            keep_going: false,
            timings: false,
            future_incompat: false,
            package_profiles: Default::default(),
        },
        &reporter(),
    )
    .unwrap();
    assert_eq!(second.cache_hits, second.units);

    let output = Command::new(&second.binaries[0]).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "hello from libfoo"
    );

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn compiles_tests_and_examples() {
    let dir = fixture();
    let home = dir.join(".updraft-home");
    let store = Store::with_root(home).unwrap();
    let workspace = load_workspace(&dir).unwrap();
    let index = FixtureIndex::new(Vec::new());
    let options = ResolveOptions::new(platform());
    let resolved = resolve(&workspace, &index, None, &options).unwrap();
    let fetcher = Fetcher::new(store.clone(), true, &resolved, reporter());

    let selection = TargetSelection {
        lib: false,
        bins: false,
        examples: true,
        tests: true,
        benches: false,
    };
    let units =
        build_graph_with(&resolved, &fetcher, "debug", CompileMode::Build, selection).unwrap();
    let result = build(
        &units,
        &store,
        &dir.join("target/updraft/debug"),
        &BuildOptions {
            release: false,
            mode: CompileMode::Build,
            platform: platform(),
            target: None,
            jobs: None,
            env: Default::default(),
            linker: None,
            profile: Default::default(),
            profile_name: "debug".into(),
            build_override: None,
            keep_going: false,
            timings: false,
            future_incompat: false,
            package_profiles: Default::default(),
        },
        &reporter(),
    )
    .unwrap();

    // lib test harness + explicit test + example
    assert_eq!(result.binaries.len(), 3);
    for binary in &result.binaries {
        let output = Command::new(binary).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let example = result
        .binaries
        .iter()
        .find(|path| path.to_string_lossy().contains("example"))
        .unwrap();
    let output = Command::new(example).output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("example: hello from libfoo"));

    fs::remove_dir_all(&dir).unwrap();
}
