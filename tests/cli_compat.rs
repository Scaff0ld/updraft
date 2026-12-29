use std::{fs, path::PathBuf, process::Command};

use serde_json::Value;
use updraft::{
    graph::{CompileMode, TargetNameFilter, TargetSelection, build_graph_filtered},
    index::FixtureIndex,
    manifest::load_workspace,
    platform::Platform,
    report::{Reporter, Verbosity},
    resolver::{ResolveOptions, resolve},
    store::Store,
};

static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("updraft-cli-{label}-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn updraft_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_updraft"))
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

#[test]
fn version_and_list_flags_work_globally() {
    let ver = Command::new(updraft_bin()).arg("-V").output().unwrap();
    assert!(ver.status.success());
    let out = String::from_utf8_lossy(&ver.stdout);
    assert!(out.starts_with("updraft "));

    let list = Command::new(updraft_bin()).arg("--list").output().unwrap();
    assert!(list.status.success());
    let list_out = String::from_utf8_lossy(&list.stdout);
    assert!(list_out.contains("build"));
    assert!(list_out.contains("publish"));
    assert!(list_out.contains("resolve"));
}

#[test]
fn rustc_print_and_unstable_flags_work_without_nightly() {
    let print = Command::new(updraft_bin())
        .args(["rustc", "--print", "cfg"])
        .output()
        .unwrap();
    assert!(
        print.status.success(),
        "{}",
        String::from_utf8_lossy(&print.stderr)
    );
    let out = String::from_utf8_lossy(&print.stdout);
    assert!(out.contains("target_os="));
    assert!(out.contains("target_arch="));

    let accepted = Command::new(updraft_bin())
        .args(["-Z", "unstable-options", "version"])
        .output()
        .unwrap();
    assert!(accepted.status.success());

    let rejected = Command::new(updraft_bin())
        .args(["-Z", "build-std", "version"])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("not supported"));
}

#[test]
fn new_and_init_and_verify_and_locate_project() {
    let base = temp_dir("new");
    let pkg = base.join("demo");

    let status = Command::new(updraft_bin())
        .args(["new", "--lib", pkg.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success());
    assert!(pkg.join("Cargo.toml").is_file());
    assert!(pkg.join("src/lib.rs").is_file());
    assert!(pkg.join(".gitignore").is_file());
    let toml_text = fs::read_to_string(pkg.join("Cargo.toml")).unwrap();
    assert!(toml_text.contains("edition = \"2024\""));

    let verify = Command::new(updraft_bin())
        .args([
            "verify-project",
            "--manifest-path",
            pkg.join("Cargo.toml").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(verify.status.success());
    let vjson: Value = serde_json::from_slice(&verify.stdout).unwrap();
    assert_eq!(vjson["success"], "true");

    let loc = Command::new(updraft_bin())
        .args([
            "locate-project",
            "--manifest-path",
            pkg.join("Cargo.toml").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(loc.status.success());
    let ljson: Value = serde_json::from_slice(&loc.stdout).unwrap();
    assert!(ljson["root"].as_str().unwrap().ends_with("Cargo.toml"));

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn add_with_target_and_remove_and_config_dual_mode() {
    let base = temp_dir("add-cfg");
    let pkg = base.join("app");
    let status = Command::new(updraft_bin())
        .args(["new", pkg.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success());

    let add = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args([
            "--offline",
            "add",
            "libc@0.2",
            "--target",
            "cfg(unix)",
            "--features",
            "std",
            "--optional",
        ])
        .status()
        .unwrap();
    assert!(add.success());

    let toml_text = fs::read_to_string(pkg.join("Cargo.toml")).unwrap();
    assert!(
        toml_text.contains("[target.\"cfg(unix)\".dependencies]")
            || toml_text.contains("[target.'cfg(unix)'.dependencies]")
    );
    assert!(toml_text.contains("libc"));
    assert!(toml_text.contains("optional = true"));

    let rm = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["rm", "libc", "--target", "cfg(unix)"])
        .status()
        .unwrap();
    assert!(rm.success());
    let toml_after = fs::read_to_string(pkg.join("Cargo.toml")).unwrap();
    assert!(!toml_after.contains("libc"));

    // Dual config: Updraft --set + Cargo `config get`
    let set = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["config", "--set", "build.jobs=4"])
        .status()
        .unwrap();
    assert!(set.success());

    let get = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["config", "get", "build.jobs", "--format", "json"])
        .output()
        .unwrap();
    assert!(get.status.success());
    let val: Value = serde_json::from_slice(&get.stdout).unwrap();
    assert_eq!(val, 4);

    // Alias expansion from `.updraft/config.toml`
    let set_alias = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["config", "--set", "alias.vp=verify-project"])
        .status()
        .unwrap();
    assert!(set_alias.success());
    let vp = Command::new(updraft_bin())
        .current_dir(&pkg)
        .arg("vp")
        .output()
        .unwrap();
    assert!(vp.status.success());
    let vp_json: Value = serde_json::from_slice(&vp.stdout).unwrap();
    assert_eq!(vp_json["success"], "true");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn add_path_writes_a_dependency_relative_to_the_manifest() {
    let base = temp_dir("add-path");
    let dep = base.join("dep");
    let app = base.join("app");
    for args in [
        vec!["new", "--lib", dep.to_str().unwrap()],
        vec!["new", app.to_str().unwrap()],
    ] {
        assert!(
            Command::new(updraft_bin())
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    // Run from a subdirectory with an absolute --path: the path written to
    // app/Cargo.toml must be relative to the manifest, like Cargo does.
    let add = Command::new(updraft_bin())
        .current_dir(app.join("src"))
        .args(["--offline", "add", "--path", dep.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );

    let toml_text = fs::read_to_string(app.join("Cargo.toml")).unwrap();
    assert!(
        toml_text.contains("path = \"../dep\""),
        "unexpected manifest:\n{toml_text}"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn workspace_package_inheritance_reaches_build_and_metadata() {
    let base = temp_dir("ws-inherit");
    fs::write(
        base.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\n\n[workspace.package]\nversion = \"1.2.3\"\nedition = \"2021\"\nrust-version = \"1.70\"\n",
    )
    .unwrap();
    fs::create_dir_all(base.join("app/src")).unwrap();
    fs::write(
        base.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion.workspace = true\nedition.workspace = true\nrust-version.workspace = true\n",
    )
    .unwrap();
    // `[u8].into_iter()` yields `u8` by value only since edition 2021: this
    // fails to compile if the inherited edition is not applied to the build.
    fs::write(
        base.join("app/src/lib.rs"),
        "pub fn first() -> u8 {\n    [7u8].into_iter().next().unwrap()\n}\n",
    )
    .unwrap();

    let metadata = Command::new(updraft_bin())
        .current_dir(&base)
        .args(["metadata", "--no-deps", "--offline"])
        .output()
        .unwrap();
    assert!(
        metadata.status.success(),
        "{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let json: Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let package = json["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "app")
        .unwrap();
    assert_eq!(package["version"], "1.2.3");
    assert_eq!(package["edition"], "2021");
    assert_eq!(package["rust_version"], "1.70");

    let build = Command::new(updraft_bin())
        .current_dir(&base)
        .args(["build", "--offline"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn missing_workspace_package_field_is_an_error() {
    let base = temp_dir("ws-missing");
    fs::write(
        base.join("Cargo.toml"),
        "[workspace]\nmembers = [\"app\"]\n",
    )
    .unwrap();
    fs::create_dir_all(base.join("app/src")).unwrap();
    fs::write(
        base.join("app/Cargo.toml"),
        "[package]\nname = \"app\"\nversion.workspace = true\n",
    )
    .unwrap();
    fs::write(base.join("app/src/lib.rs"), "pub fn x() {}\n").unwrap();

    let output = Command::new(updraft_bin())
        .current_dir(&base)
        .args(["metadata", "--no-deps", "--offline"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error inheriting `version`"),
        "unexpected error:\n{stderr}"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn package_workspace_pointer_selects_the_root() {
    let base = temp_dir("ws-pointer");
    fs::create_dir_all(base.join("ws")).unwrap();
    fs::create_dir_all(base.join("member/src")).unwrap();
    fs::write(
        base.join("ws/Cargo.toml"),
        "[workspace]\nmembers = [\"../member\"]\n\n[workspace.package]\nversion = \"9.9.9\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        base.join("member/Cargo.toml"),
        "[package]\nname = \"member\"\nversion.workspace = true\nedition.workspace = true\nworkspace = \"../ws\"\n",
    )
    .unwrap();
    fs::write(base.join("member/src/lib.rs"), "pub fn x() {}\n").unwrap();

    let output = Command::new(updraft_bin())
        .current_dir(base.join("member"))
        .args(["metadata", "--no-deps", "--offline"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let package = json["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "member")
        .unwrap();
    assert_eq!(package["version"], "9.9.9");
    assert_eq!(package["edition"], "2021");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn invalid_manifests_are_rejected_like_cargo() {
    let cases = [
        (
            "name",
            "[package]\nname = \"my crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "invalid character in package name",
        ),
        (
            "edition",
            "[package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2025\"\n",
            "unsupported edition",
        ),
        (
            "unknown-cargo-feature",
            "cargo-features = [\"no-such-feature\"]\n\
             [package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "unknown Cargo.toml feature",
        ),
        (
            "unstable-cargo-feature",
            "cargo-features = [\"test-dummy-unstable\"]\n\
             [package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            "requires a nightly version of Cargo",
        ),
        (
            "duplicate-bin",
            "[package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [[bin]]\nname = \"dup\"\npath = \"src/a.rs\"\n\n\
             [[bin]]\nname = \"dup\"\npath = \"src/b.rs\"\n",
            "duplicate bin name",
        ),
        (
            "dep-non-optional",
            "[package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nlibc = \"0.2\"\n\n\
             [features]\nextra = [\"dep:libc\"]\n",
            "but `libc` is not an optional dependency",
        ),
        (
            "links-without-build",
            "[package]\nname = \"ok\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlinks = \"clib\"\n",
            "does not have a custom build script",
        ),
    ];
    for (label, manifest, expected) in cases {
        let base = temp_dir(label);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::write(base.join("Cargo.toml"), manifest).unwrap();
        fs::write(base.join("src/main.rs"), "fn main() {}\n").unwrap();
        let output = Command::new(updraft_bin())
            .current_dir(&base)
            .args(["metadata", "--no-deps", "--offline"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{label} was accepted");
        let text = combined(&output);
        assert!(text.contains(expected), "{label}: {text}");
        let _ = fs::remove_dir_all(&base);
    }
}

#[test]
fn metadata_includes_target_flags_and_dep_kinds() {
    let base = temp_dir("meta-shape");
    let pkg = base.join("meta");
    assert!(
        Command::new(updraft_bin())
            .args(["new", "--lib", pkg.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let manifest = pkg.join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("\n[lib]\ncrate-type = [\"rlib\", \"cdylib\"]\n");
    fs::write(&manifest, &text).unwrap();

    let output = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["metadata", "--no-deps", "--offline"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let target = json["packages"][0]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|target| target["kind"][0] == "lib")
        .unwrap();
    assert_eq!(target["crate_types"], serde_json::json!(["rlib", "cdylib"]));
    assert_eq!(target["doc"], true);
    assert_eq!(target["test"], true);
    assert_eq!(target["doctest"], true);
    assert!(json["workspace_default_members"].is_array());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn test_and_bench_use_their_profiles_and_output_dirs() {
    let base = temp_dir("implicit-profiles");
    let pkg = base.join("prof");
    assert!(
        Command::new(updraft_bin())
            .args(["new", "--lib", pkg.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let manifest = pkg.join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("\n[profile.test]\nopt-level = 1\n\n[profile.bench]\nopt-level = 2\n");
    fs::write(&manifest, &text).unwrap();
    fs::write(pkg.join("src/lib.rs"), "#[test]\nfn works() {}\n").unwrap();

    let test = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["test", "--offline", "-vv"])
        .output()
        .unwrap();
    let test_out = combined(&test);
    assert!(test.status.success(), "{test_out}");
    assert!(test_out.contains("opt-level=1"), "{test_out}");
    assert!(
        pkg.join("target/updraft/debug")
            .join(exe_name("prof-test"))
            .is_file()
    );

    let bench = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["bench", "--offline", "-vv"])
        .output()
        .unwrap();
    let bench_out = combined(&bench);
    assert!(bench.status.success(), "{bench_out}");
    assert!(bench_out.contains("opt-level=2"), "{bench_out}");
    assert!(
        pkg.join("target/updraft/release")
            .join(exe_name("prof-bench"))
            .is_file()
    );

    let _ = fs::remove_dir_all(&base);
}

fn combined(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn cargo_toml_profiles_are_applied_and_config_wins() {
    let base = temp_dir("profiles");
    let pkg = base.join("app");
    assert!(
        Command::new(updraft_bin())
            .args(["new", pkg.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );

    let manifest = pkg.join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str("\n[profile.dev]\nopt-level = 1\n");
    fs::write(&manifest, &text).unwrap();

    let build = |pkg: &PathBuf| {
        Command::new(updraft_bin())
            .current_dir(pkg)
            .args(["build", "--offline", "-vv"])
            .output()
            .unwrap()
    };

    let output = build(&pkg);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("opt-level=1"),
        "the [profile.dev] from Cargo.toml was not applied"
    );

    // `.updraft/config.toml` must win over the manifest profile, like Cargo's
    // config-over-manifest precedence.
    fs::create_dir_all(pkg.join(".updraft")).unwrap();
    fs::write(
        pkg.join(".updraft/config.toml"),
        "[profile.dev]\nopt-level = 2\n",
    )
    .unwrap();
    let output = build(&pkg);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("opt-level=2"),
        "the config profile did not override the manifest profile"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn metadata_no_deps_matches_cargo_schema() {
    let base = temp_dir("meta");
    let pkg = base.join("mylib");
    Command::new(updraft_bin())
        .args(["new", "--lib", pkg.to_str().unwrap()])
        .status()
        .unwrap();

    let out = Command::new(updraft_bin())
        .current_dir(&pkg)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["version"], 1);
    assert!(json["packages"].is_array());
    assert!(json["workspace_members"].is_array());
    assert!(json["workspace_default_members"].is_array());
    assert!(json["target_directory"].is_string());
    assert!(json["workspace_root"].is_string());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn target_name_filter_selects_specific_targets() {
    let base = temp_dir("filter");
    fs::create_dir_all(base.join("src/bin")).unwrap();
    fs::create_dir_all(base.join("tests")).unwrap();
    fs::write(
        base.join("Cargo.toml"),
        "[package]\nname = \"multi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[[bin]]\nname = \"alpha\"\npath = \"src/bin/alpha.rs\"\n\n[[bin]]\nname = \"beta\"\npath = \"src/bin/beta.rs\"\n",
    )
    .unwrap();
    fs::write(base.join("src/lib.rs"), "pub fn x() -> u8 { 1 }\n").unwrap();
    fs::write(base.join("src/bin/alpha.rs"), "fn main() {}\n").unwrap();
    fs::write(base.join("src/bin/beta.rs"), "fn main() {}\n").unwrap();
    fs::write(base.join("tests/t1.rs"), "#[test] fn t1() {}\n").unwrap();
    fs::write(base.join("tests/t2.rs"), "#[test] fn t2() {}\n").unwrap();

    let ws = load_workspace(&base).unwrap();
    let index = FixtureIndex::new(Vec::new());
    let plat = Platform {
        triple: "x86_64-unknown-linux-gnu".into(),
        arch: "x86_64".into(),
        os: "linux".into(),
        env: "gnu".into(),
        rust_version: semver::Version::new(1, 100, 0),
    };
    let resolved = resolve(&ws, &index, None, &ResolveOptions::new(plat)).unwrap();
    let store = Store::with_root(base.join(".updraft-home")).unwrap();
    let fetcher =
        updraft::fetch::Fetcher::new(store, true, &resolved, Reporter::new(Verbosity::Quiet));

    let sel = TargetSelection {
        lib: false,
        bins: false,
        examples: false,
        tests: false,
        benches: false,
    };
    let filter = TargetNameFilter {
        bins: vec!["beta".into()],
        ..Default::default()
    };
    let graph = build_graph_filtered(
        &resolved,
        &fetcher,
        "debug",
        CompileMode::Build,
        sel,
        &filter,
        std::slice::from_ref(&resolved.root),
    )
    .unwrap();
    assert_eq!(graph.roots.len(), 1);
    assert_eq!(graph.units[graph.roots[0]].target_name, "beta");

    let test_filter = TargetNameFilter {
        tests: vec!["t2".into()],
        explicit_unit_tests: true,
        ..Default::default()
    };
    let test_graph = build_graph_filtered(
        &resolved,
        &fetcher,
        "debug",
        CompileMode::Build,
        sel,
        &test_filter,
        std::slice::from_ref(&resolved.root),
    )
    .unwrap();
    assert_eq!(test_graph.roots.len(), 1);
    assert_eq!(test_graph.units[test_graph.roots[0]].target_name, "t2");

    let _ = fs::remove_dir_all(&base);
}
