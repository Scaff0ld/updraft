//! Behavior tests for the CLI, one section per command.
//!
//! They run the real binary against throw-away projects. Nothing needs the
//! network: dependencies are either local paths or crates written into a fake
//! sparse-index cache that `--offline` reads. These tests pin the observable
//! behavior so the command implementations can be reorganized safely.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// The sandbox replaces `HOME` with a private directory. Cargo sets up the
/// rustup environment for test binaries implicitly; `updraft test` does not,
/// so point rustup at the real toolchains before `HOME` is overridden.
fn inherit_rustup_env(command: &mut Command) {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for (key, dir) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
        if std::env::var_os(key).is_none()
            && let Some(path) = home.as_ref().map(|home| home.join(dir))
        {
            command.env(key, path);
        }
    }
    if let Some(toolchain) = std::env::var_os("RUSTUP_TOOLCHAIN") {
        command.env("RUSTUP_TOOLCHAIN", toolchain);
    }
}

/// A scratch project plus a private `UPDRAFT_HOME`.
struct Sandbox {
    root: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("updraft-cmd-{label}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("project");
        let home = base.join("home");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&home).unwrap();
        Self { root, home }
    }

    fn write(&self, relative: &str, text: &str) -> &Self {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        self
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.root.join(relative)).unwrap_or_default()
    }

    fn exists(&self, relative: &str) -> bool {
        self.root.join(relative).exists()
    }

    /// Single-package project with a `main.rs` that prints `hello`.
    fn bin_project(&self, name: &str) -> &Self {
        self.write(
            "Cargo.toml",
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
        self.write("src/main.rs", "fn main() { println!(\"hello\"); }\n")
    }

    /// Registers `crate_name` in the offline index cache. Each entry is
    /// `(version, rust_version)`. Names must have at least four letters.
    fn fake_crate(&self, crate_name: &str, versions: &[(&str, Option<&str>)]) {
        assert!(crate_name.len() >= 4);
        let dir = self
            .home
            .join(".updraft/index/crates.io")
            .join(&crate_name[..2])
            .join(&crate_name[2..4]);
        fs::create_dir_all(&dir).unwrap();
        let lines: Vec<String> = versions
            .iter()
            .map(|(version, rust)| {
                let rust = rust
                    .map(|r| format!(",\"rust_version\":\"{r}\""))
                    .unwrap_or_default();
                format!(
                    "{{\"name\":\"{crate_name}\",\"vers\":\"{version}\",\"deps\":[],\"cksum\":\"{}\",\"features\":{{}},\"yanked\":false{rust}}}",
                    "0".repeat(64)
                )
            })
            .collect();
        fs::write(dir.join(crate_name), lines.join("\n") + "\n").unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(Path::new("."), args)
    }

    fn run_in(&self, subdir: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_updraft"));
        inherit_rustup_env(&mut command);
        command
            .current_dir(self.root.join(subdir))
            .env("UPDRAFT_HOME", &self.home)
            .env("HOME", &self.home)
            .env("RUST_BACKTRACE", "0")
            .env_remove("UPDRAFT_INDEX_URL")
            .args(args)
            .output()
            .expect("failed to launch updraft")
    }

    /// Runs and asserts success, returning stdout + stderr.
    fn ok(&self, args: &[&str]) -> String {
        self.ok_in(Path::new("."), args)
    }

    fn ok_in(&self, subdir: &Path, args: &[&str]) -> String {
        let output = self.run_in(subdir, args);
        let text = combined(&output);
        assert!(
            output.status.success(),
            "`updraft {}` failed:\n{text}",
            args.join(" ")
        );
        text
    }

    /// Runs and asserts failure, returning stdout + stderr.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let text = combined(&output);
        assert!(
            !output.status.success(),
            "`updraft {}` should have failed:\n{text}",
            args.join(" ")
        );
        text
    }
}

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.root.parent().unwrap());
    }
}

/// Reads the version of `name` recorded in `Updraft.lock` (Cargo.lock TOML).
fn locked_version(sandbox: &Sandbox, name: &str) -> Option<String> {
    let lock: toml_edit::DocumentMut = sandbox.read("Updraft.lock").parse().ok()?;
    lock["package"]
        .as_array_of_tables()?
        .iter()
        .find(|package| package["name"].as_str() == Some(name))
        .and_then(|package| package["version"].as_str().map(str::to_owned))
}

fn lock_contains(sandbox: &Sandbox, name: &str) -> bool {
    locked_version(sandbox, name).is_some()
}

// ---------------------------------------------------------------- build

#[test]
fn build_produces_binary_and_run_executes_it() {
    let sandbox = Sandbox::new("build-run");
    sandbox.bin_project("hello-app");
    sandbox.ok(&["build"]);
    assert!(sandbox.exists(&format!("target/updraft/debug/{}", exe_name("hello-app"))));
    assert!(sandbox.exists("Updraft.lock"));
    assert!(sandbox.ok(&["run"]).contains("hello"));
}

#[test]
fn build_reuses_the_resolve_saved_by_updraft_resolve() {
    let sandbox = Sandbox::new("resolve-cache");
    sandbox.bin_project("resolver");
    sandbox.ok(&["resolve", "--offline"]);
    let text = sandbox.ok(&["build", "--offline"]);
    assert!(text.contains("loaded cached resolve"), "{text}");
}

#[test]
fn online_build_reuses_the_offline_plan() {
    let sandbox = Sandbox::new("plan");
    sandbox.bin_project("planner");
    sandbox.ok(&["build", "--offline"]);
    let text = sandbox.ok(&["build"]);
    assert!(text.contains("loaded cached plan"), "{text}");
}

#[test]
fn run_selects_a_named_example() {
    let sandbox = Sandbox::new("example");
    sandbox.bin_project("exapp");
    sandbox.write(
        "examples/demo.rs",
        "fn main() { println!(\"example works\"); }\n",
    );
    assert!(
        sandbox
            .ok(&["run", "--example", "demo"])
            .contains("example works")
    );
}

#[test]
fn build_bin_selects_declared_bin_tables() {
    let sandbox = Sandbox::new("build-bin");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"multi\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[bin]]\nname = \"alpha\"\npath = \"src/bin/alpha.rs\"\n\n[[bin]]\nname = \"beta\"\npath = \"src/bin/beta.rs\"\n",
    );
    sandbox.write("src/bin/alpha.rs", "fn main() {}\n");
    sandbox.write("src/bin/beta.rs", "fn main() {}\n");
    sandbox.ok(&["build", "--bin", "beta"]);
    assert!(sandbox.exists(&format!("target/updraft/debug/{}", exe_name("beta"))));
    assert!(!sandbox.exists(&format!("target/updraft/debug/{}", exe_name("alpha"))));
}

#[test]
fn check_succeeds_and_reports_compile_errors() {
    let sandbox = Sandbox::new("check");
    sandbox.bin_project("checked");
    sandbox.ok(&["check"]);
    sandbox.write("src/main.rs", "fn main() { let x: u8 = \"no\"; }\n");
    let text = sandbox.fails(&["check"]);
    assert!(text.contains("mismatched types"), "{text}");
}

fn broken_workspace(sandbox: &Sandbox) {
    sandbox.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\"]\nresolver = \"2\"\n",
    );
    for name in ["a", "b", "d"] {
        sandbox.write(
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        );
    }
    sandbox.write(
        "c/Cargo.toml",
        "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\na = { path = \"../a\" }\n",
    );
    sandbox.write("a/src/lib.rs", "pub fn f() -> u8 { \"broken\" }\n");
    sandbox.write("b/src/lib.rs", "pub fn f() {}\n");
    sandbox.write("d/src/lib.rs", "pub fn f() {}\n");
    sandbox.write("c/src/lib.rs", "pub fn f() { a::f(); }\n");
}

fn built_libs(sandbox: &Sandbox) -> Vec<String> {
    let deps = sandbox.root.join("target/updraft/debug/deps");
    let mut libs: Vec<String> = fs::read_dir(deps)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".rlib"))
                .collect()
        })
        .unwrap_or_default();
    libs.sort();
    libs
}

#[test]
fn keep_going_builds_independent_members_and_skips_dependents() {
    let sandbox = Sandbox::new("keep-going");
    broken_workspace(&sandbox);
    let text = sandbox.fails(&["build", "--workspace", "--keep-going", "-j", "1"]);
    assert!(
        text.contains("were not built because a dependency failed"),
        "{text}"
    );
    let libs = built_libs(&sandbox);
    assert!(libs.iter().any(|n| n.starts_with("libb-")), "{libs:?}");
    assert!(libs.iter().any(|n| n.starts_with("libd-")), "{libs:?}");
    assert!(!libs.iter().any(|n| n.starts_with("libc-")), "{libs:?}");
}

#[test]
fn without_keep_going_the_first_error_stops_the_build() {
    let sandbox = Sandbox::new("no-keep-going");
    broken_workspace(&sandbox);
    let text = sandbox.fails(&["build", "--workspace", "-j", "1"]);
    assert!(
        !text.contains("were not built because a dependency failed"),
        "{text}"
    );
}

#[test]
fn timings_writes_an_html_report() {
    let sandbox = Sandbox::new("timings");
    sandbox.bin_project("timed");
    sandbox.ok(&["build", "--timings"]);
    let report = sandbox.read("target/updraft/debug/timings/updraft-timing.html");
    assert!(report.contains("<h1>updraft timings</h1>"), "{report}");
    assert!(report.contains("Cache hits"), "{report}");
    assert!(report.contains("timed"));
}

#[test]
fn future_incompat_report_is_saved_when_rustc_reports_one() {
    let sandbox = Sandbox::new("future-incompat");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"fi\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write(
        "src/lib.rs",
        "#![warn(dependency_on_unit_never_type_fallback)]\npub fn g() { fn h<T: Default>() -> Result<T, ()> { Ok(T::default()) } let _ = h().unwrap_or_else(|_| panic!()); }\n",
    );
    let output = sandbox.run(&["build", "--future-incompat-report"]);
    let text = combined(&output);
    // Rustc versions differ: some only warn (and updraft saves a report),
    // newer ones reject the snippet outright. Only assert when it warned.
    if output.status.success() && text.contains("will be rejected by a future version of Rust") {
        assert!(sandbox.exists("target/updraft/debug/future-incompat-report.json"));
    }
}

#[test]
fn auto_discovered_bin_and_required_features() {
    let sandbox = Sandbox::new("auto-targets");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"auto\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [features]\nextra = []\n\n\
         [[example]]\nname = \"ex\"\npath = \"examples/ex.rs\"\nrequired-features = [\"extra\"]\n",
    );
    sandbox.write("src/lib.rs", "");
    sandbox.write("src/bin/tool.rs", "fn main() {}\n");
    sandbox.write("examples/ex.rs", "fn main() {}\n");

    // src/bin/tool.rs is discovered without a [[bin]] table.
    sandbox.ok(&["--offline", "build", "--bin", "tool"]);

    // The example is skipped implicitly, but errors when named explicitly.
    sandbox.ok(&["--offline", "build", "--all-targets"]);
    let text = sandbox.fails(&["--offline", "build", "--example", "ex"]);
    assert!(text.contains("requires the features"), "{text}");
    sandbox.ok(&[
        "--offline",
        "build",
        "--example",
        "ex",
        "--features",
        "extra",
    ]);
}

#[test]
fn lib_crate_type_produces_the_requested_artifacts() {
    let sandbox = Sandbox::new("crate-type");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"ct\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lib]\ncrate-type = [\"cdylib\", \"rlib\"]\n",
    );
    sandbox.write(
        "src/lib.rs",
        "#[no_mangle]\npub extern \"C\" fn f() -> u32 { 1 }\n",
    );
    sandbox.ok(&["--offline", "build"]);

    let deps = sandbox.root.join("target/updraft/debug/deps");
    let names: Vec<String> = fs::read_dir(&deps)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let (shared, shared_prefix) = if cfg!(target_os = "windows") {
        (".dll", "ct-")
    } else if cfg!(target_os = "macos") {
        (".dylib", "libct-")
    } else {
        (".so", "libct-")
    };
    assert!(
        names
            .iter()
            .any(|name| name.starts_with("libct-") && name.ends_with(".rlib")),
        "{names:?}"
    );
    assert!(
        names.iter().any(|name| {
            (name.starts_with(shared_prefix) || name.starts_with("libct-"))
                && name.ends_with(shared)
        }),
        "{names:?}"
    );
}

#[test]
fn target_flags_control_harness_and_testing() {
    let sandbox = Sandbox::new("target-flags");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"flags\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [[test]]\nname = \"custom\"\npath = \"tests/custom.rs\"\nharness = false\n\n\
         [[test]]\nname = \"skipped\"\npath = \"tests/skipped.rs\"\ntest = false\n",
    );
    sandbox.write("src/lib.rs", "");
    sandbox.write(
        "tests/custom.rs",
        "fn main() { println!(\"custom harness ok\"); }\n",
    );
    sandbox.write(
        "tests/skipped.rs",
        "#[test]\nfn nope() { panic!(\"skipped target ran\"); }\n",
    );

    let output = sandbox.ok(&["--offline", "test"]);
    // harness = false: the binary has its own main and no libtest output.
    assert!(output.contains("custom harness ok"), "{output}");
    // test = false: the target is not even built.
    assert!(!output.contains("skipped target ran"), "{output}");
}

#[test]
fn bin_filename_renames_the_binary_and_run_still_finds_the_target() {
    let sandbox = Sandbox::new("bin-filename");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"fname\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [[bin]]\nname = \"tool\"\npath = \"src/tool.rs\"\nfilename = \"renamed\"\n",
    );
    sandbox.write("src/tool.rs", "fn main() { println!(\"renamed ran\"); }\n");

    sandbox.ok(&["--offline", "build"]);
    assert!(sandbox.exists(&format!("target/updraft/debug/{}", exe_name("renamed"))));
    assert!(!sandbox.exists(&format!("target/updraft/debug/{}", exe_name("tool"))));

    // `run --bin tool` selects by target name, not by file name.
    assert!(
        sandbox
            .ok(&["--offline", "run", "--bin", "tool"])
            .contains("renamed ran")
    );
}

#[test]
fn target_edition_overrides_the_package_edition() {
    let sandbox = Sandbox::new("target-edition");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"ed\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [[bin]]\nname = \"oldbin\"\npath = \"src/bin/oldbin.rs\"\nedition = \"2018\"\n",
    );
    sandbox.write("src/bin/oldbin.rs", "fn main() {}\n");
    let output = sandbox.ok(&["--offline", "build", "--bin", "oldbin", "-vv"]);
    assert!(output.contains("edition\" \"2018"), "{output}");
}

#[test]
fn doc_scrapes_example_calls_into_the_docs() {
    let sandbox = Sandbox::new("doc-scrape");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"scraped\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write(
        "src/lib.rs",
        "pub fn add(a: u32, b: u32) -> u32 { a + b }\n",
    );
    sandbox.write(
        "examples/demo.rs",
        "fn main() { let _ = scraped::add(1, 2); }\n",
    );

    sandbox.ok(&["doc"]);
    let html = sandbox.read("target/updraft/doc/scraped/fn.add.html");
    assert!(
        html.contains("scraped-example"),
        "the example was not scraped"
    );
    assert!(html.contains("demo.rs"), "the scraped example is missing");

    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"scraped\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [[example]]\nname = \"demo\"\npath = \"examples/demo.rs\"\ndoc-scrape-examples = false\n",
    );
    sandbox.ok(&["doc"]);
    let html = sandbox.read("target/updraft/doc/scraped/fn.add.html");
    assert!(
        !html.contains("scraped-example"),
        "doc-scrape-examples = false was ignored"
    );
}

// ---------------------------------------------------------------- clean

#[test]
fn clean_removes_the_profile_directory() {
    let sandbox = Sandbox::new("clean");
    sandbox.bin_project("cleaned");
    sandbox.ok(&["build"]);
    sandbox.ok(&["clean"]);
    assert!(!sandbox.exists("target/updraft/debug"));
}

#[test]
fn clean_package_only_removes_that_package() {
    let sandbox = Sandbox::new("clean-p");
    sandbox.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"libx\"]\nresolver = \"2\"\n",
    );
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"my-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nlibx = { path = \"../libx\" }\n",
    );
    sandbox.write("app/src/main.rs", "fn main() { libx::f(); }\n");
    sandbox.write(
        "libx/Cargo.toml",
        "[package]\nname = \"libx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("libx/src/lib.rs", "pub fn f() {}\n");
    sandbox.ok(&["build"]);
    assert!(
        built_libs(&sandbox)
            .iter()
            .any(|n| n.starts_with("liblibx-"))
    );

    sandbox.ok(&["clean", "-p", "libx"]);
    assert!(
        !built_libs(&sandbox)
            .iter()
            .any(|n| n.starts_with("liblibx-"))
    );
    assert!(
        sandbox.exists(&format!("target/updraft/debug/{}", exe_name("my-app"))),
        "other packages stay"
    );

    sandbox.ok(&["build"]);
    sandbox.ok(&["clean", "--workspace"]);
    assert!(!sandbox.exists(&format!("target/updraft/debug/{}", exe_name("my-app"))));
}

#[test]
fn clean_unknown_package_is_an_error() {
    let sandbox = Sandbox::new("clean-unknown");
    sandbox.bin_project("known");
    sandbox.ok(&["generate-lockfile"]);
    let text = sandbox.fails(&["clean", "-p", "nope"]);
    assert!(text.contains("did not match any packages"), "{text}");
}

// ---------------------------------------------------------------- update / lockfile

fn project_with_dep(sandbox: &Sandbox) {
    sandbox.fake_crate("depx", &[("1.0.0", None), ("1.1.0", None), ("1.2.0", None)]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\ndepx = \"1\"\n",
    );
    sandbox.write("src/main.rs", "fn main() {}\n");
}

#[test]
fn generate_lockfile_picks_the_newest_version() {
    let sandbox = Sandbox::new("genlock");
    project_with_dep(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.2.0"));
}

#[test]
fn update_precise_pins_and_plain_update_releases_the_pin() {
    let sandbox = Sandbox::new("precise");
    project_with_dep(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);

    sandbox.ok(&["--offline", "update", "depx", "--precise", "1.1.0"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.1.0"));

    // Unrelated updates keep the pin.
    sandbox.ok(&["--offline", "update", "--workspace"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.1.0"));

    sandbox.ok(&["--offline", "update", "depx"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.2.0"));
}

#[test]
fn update_recursive_unlocks_the_named_package() {
    let sandbox = Sandbox::new("recursive");
    project_with_dep(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    sandbox.ok(&["--offline", "update", "depx", "--precise", "1.0.0"]);
    sandbox.ok(&["--offline", "update", "depx", "--recursive"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.2.0"));
}

#[test]
fn update_validates_its_flag_combinations() {
    let sandbox = Sandbox::new("update-flags");
    project_with_dep(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert!(
        sandbox
            .fails(&["--offline", "update", "--precise", "1.0.0"])
            .contains("exactly one package")
    );
    assert!(
        sandbox
            .fails(&["--offline", "update", "--workspace", "depx"])
            .contains("cannot be combined")
    );
    assert!(
        sandbox
            .fails(&["--offline", "update", "nope"])
            .contains("did not match any packages")
    );
}

#[test]
fn resolve_is_platform_independent_and_build_uses_only_the_current_platform() {
    let sandbox = Sandbox::new("all-targets");
    // Target a cfg that is false on the host so the dependency stays inactive
    // during the offline build (only the index entry is faked, not a tarball).
    let inactive_cfg = if cfg!(windows) { "unix" } else { "windows" };
    sandbox.write(
        "Cargo.toml",
        &format!(
            "[package]\nname = \"platforms\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\ntargetonly = {{ version = \"1\", optional = true }}\n\n\
             [features]\ndefault = []\nenable = [\"dep:targetonly\"]\n\n\
             [target.'cfg({inactive_cfg})'.dependencies]\ntargetonly = \"1\"\n"
        ),
    );
    sandbox.write("src/main.rs", "fn main() {}\n");
    sandbox.fake_crate("targetonly", &[("1.0.0", None)]);

    // Resolving writes every platform's dependency into the lockfile.
    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert!(
        lock_contains(&sandbox, "targetonly"),
        "the platform-specific dependency is missing from the lockfile"
    );

    // But a build on this host does not compile it.
    let graph = sandbox.ok(&["--offline", "build", "--unit-graph"]);
    let graph: serde_json::Value = {
        let start = graph.find('{').expect("no JSON in the unit graph output");
        let mut parser =
            serde_json::Deserializer::from_str(&graph[start..]).into_iter::<serde_json::Value>();
        parser
            .next()
            .expect("no unit graph in the output")
            .expect("invalid unit graph JSON")
    };
    assert!(
        !graph["units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unit| unit["package"]["name"] == "targetonly"),
        "an inactive target's dependency entered the build graph"
    );
    sandbox.ok(&["--offline", "build"]);

    // A stale lockfile is rejected with --locked.
    let mut doc: toml_edit::DocumentMut = sandbox.read("Updraft.lock").parse().unwrap();
    let packages = doc["package"].as_array_of_tables_mut().unwrap();
    let index = packages
        .iter()
        .position(|table| table["name"].as_str() == Some("targetonly"))
        .unwrap();
    packages.remove(index);
    sandbox.write("Updraft.lock", &doc.to_string());
    assert!(
        sandbox
            .fails(&["--offline", "--locked", "build"])
            .contains("lockfile needs to be updated")
    );
}

// ---------------------------------------------------------------- resolver version

#[test]
fn resolver_version_controls_the_msrv_default() {
    // Cargo: `allow` before resolver 3, `fallback` from 3 on.
    for (edition, resolver, expected) in [
        ("2021", "", "2.0.0"),
        ("2024", "", "1.0.0"),
        ("2024", "resolver = \"1\"\n", "2.0.0"),
    ] {
        let sandbox = Sandbox::new("resolver-version");
        sandbox.fake_crate("depx", &[("1.0.0", Some("1.50")), ("2.0.0", Some("1.200"))]);
        sandbox.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n{resolver}\
                 [dependencies]\ndepx = \"*\"\n"
            ),
        );
        sandbox.write("src/main.rs", "fn main() {}\n");
        sandbox.ok(&["--offline", "generate-lockfile"]);
        assert_eq!(
            locked_version(&sandbox, "depx").as_deref(),
            Some(expected),
            "edition {edition} with {resolver:?}"
        );
    }
}

#[test]
fn invalid_resolver_version_is_an_error() {
    let sandbox = Sandbox::new("resolver-invalid");
    sandbox.bin_project("badres");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"badres\"\nversion = \"0.1.0\"\nedition = \"2021\"\nresolver = \"9\"\n",
    );
    let text = sandbox.fails(&["--offline", "generate-lockfile"]);
    assert!(
        text.contains("`resolver` setting `9` is not valid"),
        "{text}"
    );
}

// ---------------------------------------------------------------- patch / replace

#[test]
fn add_base_writes_and_resolves_paths_relative_to_a_named_base() {
    let sandbox = Sandbox::new("add-base");
    sandbox.write("Cargo.toml", "[workspace]\nmembers = [\"app\"]\n");
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("app/src/lib.rs", "");
    sandbox.write(
        "libs/mylib/Cargo.toml",
        "[package]\nname = \"mylib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("libs/mylib/src/lib.rs", "pub fn y() {}\n");

    let add = sandbox.run_in(
        Path::new("app"),
        &[
            "--offline",
            "add",
            "--path",
            "../libs/mylib",
            "--base",
            "workspace",
        ],
    );
    assert!(add.status.success(), "{}", combined(&add));
    let manifest = sandbox.read("app/Cargo.toml");
    assert!(manifest.contains("path = \"libs/mylib\""), "{manifest}");
    assert!(manifest.contains("base = \"workspace\""), "{manifest}");
    sandbox.ok_in(Path::new("app"), &["--offline", "build"]);

    // A configured path base resolves the written path from that directory.
    sandbox.write(".updraft/config.toml", "[path-bases]\nlocal = \"libs\"\n");
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nmylib = { path = \"mylib\", base = \"local\" }\n",
    );
    sandbox.ok_in(Path::new("app"), &["--offline", "build"]);
}

#[test]
fn artifact_dependency_env_reaches_the_build_script() {
    let sandbox = Sandbox::new("artifact-dep");
    sandbox.write("Cargo.toml", "[workspace]\nmembers = [\"app\", \"dep\"]\n");
    sandbox.write(
        "dep/Cargo.toml",
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("dep/src/main.rs", "fn main() { println!(\"artifact\"); }\n");
    sandbox.write("dep/src/lib.rs", "pub fn lib() {}\n");
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n\
         [build-dependencies]\ndep = { path = \"../dep\", artifact = \"bin\" }\n",
    );
    sandbox.write(
        "app/src/main.rs",
        "fn main() { println!(\"{}\", env!(\"ARTIFACT\")); }\n",
    );
    sandbox.write(
        "app/build.rs",
        "fn main() {\n\
             let path = std::env::var(\"CARGO_BIN_FILE_DEP\").expect(\"CARGO_BIN_FILE_DEP\");\n\
             let dir = std::env::var(\"CARGO_BIN_DIR_DEP\").expect(\"CARGO_BIN_DIR_DEP\");\n\
             assert!(std::path::Path::new(&path).is_file(), \"{path}\");\n\
             assert_eq!(std::path::Path::new(&path).parent().unwrap(), std::path::Path::new(&dir));\n\
             println!(\"cargo::rustc-env=ARTIFACT={path}\");\n\
         }\n",
    );

    let output = sandbox.run_in(Path::new("app"), &["--offline", "run"]);
    let text = combined(&output);
    assert!(output.status.success(), "{text}");
    let dep_path = if cfg!(windows) {
        "deps\\dep-"
    } else {
        "deps/dep-"
    };
    assert!(text.contains(dep_path), "{text}");

    // Invalid artifact specifiers are rejected.
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ndep = { path = \"../dep\", artifact = \"bogus\" }\n",
    );
    assert!(
        sandbox
            .fails(&["--offline", "generate-lockfile"])
            .contains("not a valid artifact specifier")
    );
}

#[test]
fn patch_from_cargo_toml_replaces_a_registry_dependency() {
    let sandbox = Sandbox::new("patch");
    sandbox.fake_crate("depx", &[("1.0.0", None)]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ndepx = \"1\"\n\n\
         [patch.crates-io]\ndepx = { path = \"local-depx\" }\n",
    );
    sandbox.write("src/main.rs", "fn main() {}\n");
    sandbox.write(
        "local-depx/Cargo.toml",
        "[package]\nname = \"depx\"\nversion = \"1.2.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("local-depx/src/lib.rs", "pub fn patched() {}\n");

    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("1.2.0"));
    assert!(
        sandbox.read("Updraft.lock").contains("path+"),
        "{}",
        sandbox.read("Updraft.lock")
    );
}

#[test]
fn patch_that_does_not_match_the_requirement_is_ignored() {
    let sandbox = Sandbox::new("patch-mismatch");
    sandbox.fake_crate("depx", &[("2.0.0", None)]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ndepx = \"2\"\n\n\
         [patch.crates-io]\ndepx = { path = \"local-depx\" }\n",
    );
    sandbox.write("src/main.rs", "fn main() {}\n");
    sandbox.write(
        "local-depx/Cargo.toml",
        "[package]\nname = \"depx\"\nversion = \"1.2.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("local-depx/src/lib.rs", "pub fn patched() {}\n");

    sandbox.ok(&["--offline", "generate-lockfile"]);
    // Cargo only uses a patch whose version satisfies the requirement.
    assert_eq!(locked_version(&sandbox, "depx").as_deref(), Some("2.0.0"));
}

#[test]
fn replace_from_cargo_toml_is_applied() {
    let sandbox = Sandbox::new("replace");
    sandbox.fake_crate("depx", &[("1.0.0", None)]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ndepx = \"1\"\n\n\
         [replace]\n\"depx:1.0.0\" = { path = \"local-depx\" }\n",
    );
    sandbox.write("src/main.rs", "fn main() {}\n");
    sandbox.write(
        "local-depx/Cargo.toml",
        "[package]\nname = \"depx\"\nversion = \"1.0.0\"\nedition = \"2021\"\n",
    );
    sandbox.write("local-depx/src/lib.rs", "pub fn replaced() {}\n");

    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert!(
        sandbox.read("Updraft.lock").contains("path+"),
        "{}",
        sandbox.read("Updraft.lock")
    );
}

#[test]
fn generate_lockfile_rejects_unsupported_publish_time() {
    let sandbox = Sandbox::new("publish-time");
    project_with_dep(&sandbox);
    let text = sandbox.fails(&[
        "--offline",
        "generate-lockfile",
        "--publish-time",
        "2020-01-01T00:00:00Z",
    ]);
    assert!(text.contains("not supported"), "{text}");
}

#[test]
fn locked_build_requires_an_existing_lockfile() {
    let sandbox = Sandbox::new("locked");
    project_with_dep(&sandbox);
    let text = sandbox.fails(&["--offline", "--locked", "build"]);
    assert!(text.contains("lockfile does not exist"), "{text}");
}

// ---------------------------------------------------------------- tree

fn feature_workspace(sandbox: &Sandbox) {
    sandbox.fake_crate("optc", &[("1.0.0", None)]);
    sandbox.fake_crate("devc", &[("1.0.0", None)]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"treed\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\noptc = { version = \"1\", optional = true }\n[dev-dependencies]\ndevc = \"1\"\n[features]\nfancy = [\"dep:optc\"]\n",
    );
    sandbox.write("src/lib.rs", "pub fn f() {}\n");
}

#[test]
fn tree_shows_optional_dependencies_only_with_their_feature() {
    let sandbox = Sandbox::new("tree-features");
    feature_workspace(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    let plain = sandbox.ok(&["--offline", "tree"]);
    assert!(!plain.contains("optc"), "{plain}");
    let with_feature = sandbox.ok(&["--offline", "tree", "--features", "fancy"]);
    assert!(with_feature.contains("optc v1.0.0"), "{with_feature}");
    let all = sandbox.ok(&["--offline", "tree", "--all-features"]);
    assert!(all.contains("optc v1.0.0"), "{all}");
}

#[test]
fn tree_edges_filter_dev_dependencies() {
    let sandbox = Sandbox::new("tree-edges");
    feature_workspace(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert!(sandbox.ok(&["--offline", "tree"]).contains("devc v1.0.0"));
    let no_dev = sandbox.ok(&["--offline", "tree", "-e", "no-dev"]);
    assert!(!no_dev.contains("devc"), "{no_dev}");
}

#[test]
fn tree_exclude_requires_workspace() {
    let sandbox = Sandbox::new("tree-exclude");
    feature_workspace(&sandbox);
    sandbox.ok(&["--offline", "generate-lockfile"]);
    assert!(
        sandbox
            .fails(&["--offline", "tree", "--exclude", "treed"])
            .contains("--workspace")
    );
}

// ---------------------------------------------------------------- add / remove

#[test]
fn add_picks_a_version_compatible_with_the_package_rust_version() {
    let sandbox = Sandbox::new("add-msrv");
    sandbox.fake_crate("newc", &[("1.0.0", Some("1.50")), ("2.0.0", Some("1.99"))]);
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\nrust-version = \"1.60\"\n",
    );
    sandbox.write("src/main.rs", "fn main() {}\n");

    sandbox.ok(&["--offline", "add", "newc"]);
    assert!(
        sandbox.read("Cargo.toml").contains("newc = \"1.0.0\""),
        "{}",
        sandbox.read("Cargo.toml")
    );

    sandbox.ok(&["--offline", "remove", "newc"]);
    assert!(!sandbox.read("Cargo.toml").contains("newc"));

    sandbox.ok(&["--offline", "add", "newc", "--ignore-rust-version"]);
    assert!(
        sandbox.read("Cargo.toml").contains("newc = \"2.0.0\""),
        "{}",
        sandbox.read("Cargo.toml")
    );
}

#[test]
fn add_dry_run_does_not_touch_the_manifest() {
    let sandbox = Sandbox::new("add-dry");
    sandbox.fake_crate("dryc", &[("1.0.0", None)]);
    sandbox.bin_project("dry");
    let before = sandbox.read("Cargo.toml");
    sandbox.ok(&["--offline", "add", "dryc", "--dry-run"]);
    assert_eq!(before, sandbox.read("Cargo.toml"));
}

// ---------------------------------------------------------------- lints

#[test]
fn lints_from_cargo_toml_reach_rustc() {
    // Direct lints.
    let sandbox = Sandbox::new("lints");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"linted\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lints.rust]\nunused = \"deny\"\n",
    );
    sandbox.write("src/main.rs", "fn main() { let x = 1; }\n");
    assert!(
        sandbox
            .fails(&["--offline", "build"])
            .contains("unused variable")
    );

    // Workspace inheritance: `[lints] workspace = true`.
    let sandbox = Sandbox::new("lints-ws");
    sandbox.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\n\n[workspace.lints.rust]\nunused = \"deny\"\n",
    );
    sandbox.write(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lints]\nworkspace = true\n",
    );
    sandbox.write("app/src/main.rs", "fn main() { let x = 1; }\n");
    let output = sandbox.run_in(Path::new("app"), &["--offline", "build"]);
    assert!(!output.status.success());
    assert!(combined(&output).contains("unused variable"));

    // Priority: lower priorities are passed first, so higher ones win.
    let sandbox = Sandbox::new("lints-priority");
    sandbox.write(
        "Cargo.toml",
        "[package]\nname = \"prio\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [lints.rust]\nunused_variables = \"allow\"\nunused = { level = \"warn\", priority = 1 }\n",
    );
    sandbox.write("src/main.rs", "fn main() { let x = 1; }\n");
    let text = sandbox.ok(&["--offline", "build", "-vv"]);
    let allow = text.find("--allow=unused_variables").expect("allow flag");
    let warn = text.find("--warn=unused").expect("warn flag");
    assert!(allow < warn, "lints must be ordered by priority:\n{text}");
}

// ---------------------------------------------------------------- config / misc

#[test]
fn config_get_works_without_a_global_config_file() {
    let sandbox = Sandbox::new("config");
    sandbox.bin_project("cfg");
    sandbox.ok(&["config", "--set", "build.jobs=4"]);
    let json = sandbox.ok(&["config", "get", "build.jobs", "--format", "json"]);
    assert!(json.trim().ends_with('4'), "{json}");
}

#[test]
fn locate_project_and_metadata_describe_the_workspace() {
    let sandbox = Sandbox::new("metadata");
    sandbox.bin_project("meta");
    let located = sandbox.ok(&["locate-project"]);
    assert!(located.contains("Cargo.toml"), "{located}");
    let metadata = sandbox.ok(&["metadata", "--no-deps", "--format-version", "1"]);
    let json: serde_json::Value = serde_json::from_str(metadata.trim()).expect("metadata is JSON");
    assert_eq!(json["packages"][0]["name"], "meta");
}
