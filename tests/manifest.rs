use std::{fs, path::PathBuf};

use updraft::manifest::{DepKind, TargetKind, load_workspace, read_targets};

fn tmp_workspace(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("updraft-test-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("crates/app/src")).unwrap();
    fs::create_dir_all(dir.join("crates/lib/src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        r#"
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
anyhow = "1"
"#,
    )
    .unwrap();
    fs::write(
        dir.join("crates/app/Cargo.toml"),
        r#"
[package]
name = "app"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = { workspace = true }
anyhow.workspace = true
renamed = { package = "itoa", version = "1" }

[dev-dependencies]
pretty_assertions = "1"

[target.'cfg(unix)'.dependencies]
libc = "0.2"

[features]
default = ["fast"]
fast = []
"#,
    )
    .unwrap();
    fs::write(dir.join("crates/app/src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(
        dir.join("crates/lib/Cargo.toml"),
        r#"
[package]
name = "lib"
version = "0.2.0"
edition = "2021"

[dependencies]
serde.workspace = true

[build-dependencies]
cc = "1"
"#,
    )
    .unwrap();
    fs::write(dir.join("crates/lib/src/lib.rs"), "").unwrap();
    dir
}

#[test]
fn targets_merge_declared_with_auto_discovered() {
    let dir = std::env::temp_dir().join(format!("updraft-targets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/bin")).unwrap();
    fs::create_dir_all(dir.join("examples")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        r#"
[package]
name = "demo"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib", "rlib"]

[[bin]]
name = "declared"
path = "src/bin/declared.rs"

[[example]]
name = "featured"
path = "examples/featured.rs"
required-features = ["extra"]
harness = false
edition = "2018"
"#,
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "").unwrap();
    fs::write(dir.join("src/bin/auto.rs"), "fn main() {}").unwrap();
    fs::write(dir.join("src/bin/declared.rs"), "fn main() {}").unwrap();
    fs::write(dir.join("examples/featured.rs"), "fn main() {}").unwrap();
    fs::write(dir.join("examples/auto.rs"), "fn main() {}").unwrap();

    let targets = read_targets(&dir.join("Cargo.toml")).unwrap();
    let lib = targets.iter().find(|t| t.kind == TargetKind::Lib).unwrap();
    assert_eq!(lib.crate_types, ["cdylib", "rlib"]);
    assert!(
        targets
            .iter()
            .any(|t| t.kind == TargetKind::Bin && t.name == "auto")
    );
    assert!(
        targets
            .iter()
            .any(|t| t.kind == TargetKind::Bin && t.name == "declared")
    );
    assert!(
        targets
            .iter()
            .any(|t| t.kind == TargetKind::Example && t.name == "auto")
    );
    assert!(lib.harness && lib.test && lib.bench && lib.doc && lib.doctest);
    let featured = targets.iter().find(|t| t.name == "featured").unwrap();
    assert_eq!(featured.required_features, ["extra"]);
    assert!(!featured.harness);
    assert_eq!(featured.edition.as_deref(), Some("2018"));

    // `auto* = false` stops discovery; `build = false` disables build.rs.
    fs::write(dir.join("build.rs"), "fn main() {}").unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        r#"
[package]
name = "demo"
version = "0.1.0"
edition = "2021"
autobins = false
build = false
"#,
    )
    .unwrap();
    let targets = read_targets(&dir.join("Cargo.toml")).unwrap();
    assert!(!targets.iter().any(|t| t.kind == TargetKind::Bin));
    assert!(!targets.iter().any(|t| t.kind == TargetKind::BuildScript));

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn parses_workspace_members_and_inheritance() {
    let dir = tmp_workspace("basic");
    let ws = load_workspace(&dir).unwrap();

    assert_eq!(ws.packages.len(), 2);
    let app = ws.packages.iter().find(|p| p.name == "app").unwrap();
    let lib = ws.packages.iter().find(|p| p.name == "lib").unwrap();

    let serde = app.dependencies.iter().find(|d| d.name == "serde").unwrap();
    assert_eq!(serde.req.as_deref(), Some("1"));
    assert_eq!(serde.features, vec!["derive"]);

    let anyhow = app
        .dependencies
        .iter()
        .find(|d| d.name == "anyhow")
        .unwrap();
    assert_eq!(anyhow.req.as_deref(), Some("1"));

    let renamed = app
        .dependencies
        .iter()
        .find(|d| d.name == "renamed")
        .unwrap();
    assert_eq!(renamed.crate_name(), "itoa");

    let libc = app.dependencies.iter().find(|d| d.name == "libc").unwrap();
    assert_eq!(libc.target.as_deref(), Some("cfg(unix)"));

    assert!(
        app.dependencies
            .iter()
            .any(|d| d.kind == DepKind::Dev && d.name == "pretty_assertions")
    );

    assert_eq!(app.features["default"], vec!["fast"]);

    assert!(
        lib.dependencies
            .iter()
            .any(|d| d.kind == DepKind::Build && d.name == "cc")
    );

    fs::remove_dir_all(dir).unwrap();
}
