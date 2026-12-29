use std::{fs, path::PathBuf, process::Command, sync::Arc};

use semver::Version;
use updraft::{
    fetch::{Fetcher, GitFetcher},
    graph::build_graph,
    index::FixtureIndex,
    manifest::load_workspace,
    platform::Platform,
    report::{Reporter, Verbosity},
    resolver::{ResolveOptions, SourceId, resolve},
    store::Store,
};

fn git(args: &[&str], dir: &PathBuf) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn resolves_and_checks_out_a_git_dependency() {
    let dir = std::env::temp_dir().join(format!("updraft-git-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let repo = dir.join("gitdep");
    let app = dir.join("app");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::create_dir_all(app.join("src")).unwrap();

    fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"gitdep\"\nversion = \"0.3.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(repo.join("src/lib.rs"), "pub fn value() -> u32 { 42 }\n").unwrap();
    git(&["init", "--quiet"], &repo);
    git(&["add", "."], &repo);
    git(
        &[
            "-c",
            "user.email=a@b.c",
            "-c",
            "user.name=test",
            "commit",
            "--quiet",
            "-m",
            "init",
        ],
        &repo,
    );
    let rev = git(&["rev-parse", "HEAD"], &repo);

    fs::write(dir.join("Cargo.toml"), "[workspace]\nmembers = [\"app\"]\n").unwrap();
    fs::write(
        app.join("Cargo.toml"),
        format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ngitdep = {{ git = \"{}\", rev = \"{}\" }}\n",
            repo.display().to_string().replace('\\', "/"),
            rev
        ),
    )
    .unwrap();
    fs::write(
        app.join("src/main.rs"),
        "fn main() { println!(\"{}\", gitdep::value()); }\n",
    )
    .unwrap();

    let store = Store::with_root(dir.join(".home")).unwrap();
    let platform = Platform {
        triple: "x86_64-unknown-linux-gnu".into(),
        arch: "x86_64".into(),
        os: "linux".into(),
        env: "gnu".into(),
        rust_version: Version::new(1, 100, 0),
    };
    let git_provider = Arc::new(GitFetcher::new(
        store.clone(),
        false,
        Reporter::new(Verbosity::Quiet),
    ));
    let options = ResolveOptions::new(platform).with_git(git_provider);
    let workspace = load_workspace(&dir).unwrap();
    let index = FixtureIndex::new(Vec::new());
    let resolved = resolve(&workspace, &index, None, &options).unwrap();

    let git_node = resolved
        .nodes
        .values()
        .find(|node| node.id.name == "gitdep")
        .expect("git dep resolved");
    assert_eq!(git_node.id.version, Version::new(0, 3, 0));
    assert!(matches!(git_node.id.source, SourceId::Git { .. }));

    let fetcher = Fetcher::new(store, false, &resolved, Reporter::new(Verbosity::Quiet));
    let graph = build_graph(
        &resolved,
        &fetcher,
        "debug",
        updraft::graph::CompileMode::Build,
    )
    .unwrap();
    assert!(graph.units.len() >= 2);

    fs::remove_dir_all(&dir).unwrap();
}
