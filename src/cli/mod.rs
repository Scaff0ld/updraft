//! CLI definition.

mod cargo_bridge;
mod commands;
pub(crate) mod compat;
mod run;

pub use run::run;

use std::{ffi::OsString, path::PathBuf};

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "updraft",
    version = env!("CARGO_PKG_VERSION"),
    disable_version_flag = true,
    disable_help_subcommand = true,
    about = "Cache-first package manager and build system for Rust"
)]
pub struct Cli {
    #[command(subcommand)]
    /// Subcommand to run
    pub command: Option<Cmd>,
    #[arg(short = 'V', long = "version")]
    /// Print version info and exit
    pub version: bool,
    #[arg(long)]
    /// List installed commands
    pub list: bool,
    #[arg(long, value_name = "CODE")]
    /// Provide a detailed explanation of a rustc error code
    pub explain: Option<String>,
    #[arg(short, long, global = true)]
    /// Do not print updraft log messages
    pub quiet: bool,
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    /// Use verbose output (`-vv` for rustc commands)
    pub verbose: u8,
    #[arg(long, global = true, value_name = "WHEN", value_parser = ["auto", "always", "never"], ignore_case = true)]
    /// Coloring: `auto`, `always` or `never`
    pub color: Option<String>,
    #[arg(short = 'C', long = "directory", value_name = "DIRECTORY")]
    /// Change to DIRECTORY before doing anything
    pub directory: Option<PathBuf>,
    #[arg(short = 'Z', global = true, value_name = "FLAG")]
    /// Cargo compatibility flags (`-Z unstable-options` is accepted, `-Z help` lists them)
    pub unstable: Vec<String>,
    #[arg(long, global = true)]
    /// Assert that the lockfile is up to date
    pub locked: bool,
    #[arg(long, global = true)]
    /// Run without network access
    pub offline: bool,
    #[arg(long, global = true)]
    /// Require both `--locked` and `--offline`
    pub frozen: bool,
    #[arg(long, global = true, value_name = "KEY=VALUE|PATH")]
    /// Override a configuration value (`KEY=VALUE` or path)
    pub config: Vec<String>,
}

// Flags shared by every build-like command.
#[derive(Debug, Args, Clone, Default)]
pub struct CommonBuildArgs {
    #[arg(short = 'F', long, value_delimiter = ',')]
    /// Space or comma separated list of features to activate
    pub features: Vec<String>,
    #[arg(long)]
    /// Activate all available features
    pub all_features: bool,
    #[arg(long)]
    /// Do not activate the `default` feature
    pub no_default_features: bool,
    #[arg(short = 'p', long = "package")]
    /// Package to build
    pub package: Vec<String>,
    #[arg(long, alias = "all")]
    /// Select all packages in the workspace (`--all` is a deprecated alias)
    pub workspace: bool,
    #[arg(long, value_name = "SPEC")]
    /// Exclude packages from the selection
    pub exclude: Vec<String>,
    #[arg(long)]
    /// Build for the target triple
    pub target: Option<String>,
    #[arg(long)]
    /// Directory for generated artifacts
    pub target_dir: Option<PathBuf>,
    #[arg(long, value_delimiter = ',')]
    /// Compiler diagnostic format (`human`, `short`, `json`, ...)
    pub message_format: Vec<String>,
    #[arg(short, long)]
    /// Number of parallel jobs
    pub jobs: Option<usize>,
    #[arg(short = 'm', long)]
    /// Path to the manifest file
    pub manifest_path: Option<PathBuf>,
    #[arg(long)]
    /// Build with the specified profile
    pub profile: Option<String>,
    #[arg(long)]
    /// Ignore `rust-version` requirements of dependencies
    pub ignore_rust_version: bool,
    #[arg(long)]
    /// Keep building units that do not depend on a failed unit
    pub keep_going: bool,
    #[arg(long)]
    /// Show a future-incompatibility report after building
    pub future_incompat_report: bool,
    #[arg(long)]
    /// Write build timing information to a JSON file
    pub timings: bool,
    #[arg(long)]
    /// Output the unit graph as JSON
    pub unit_graph: bool,
}

// Target selection flags.
#[derive(Debug, Args, Clone, Default)]
pub struct TargetSelectionArgs {
    #[arg(long)]
    /// Build only this package's library
    pub lib: bool,
    #[arg(long, value_name = "NAME")]
    /// Build only the specified binary
    pub bin: Vec<String>,
    #[arg(long)]
    /// Build all binaries
    pub bins: bool,
    #[arg(long, value_name = "NAME")]
    /// Build only the specified example
    pub example: Vec<String>,
    #[arg(long)]
    /// Build all examples
    pub examples: bool,
    #[arg(long, value_name = "NAME")]
    /// Build only the specified test target
    pub test: Vec<String>,
    #[arg(long)]
    /// Build all targets that have `test = true` set
    pub tests: bool,
    #[arg(long, value_name = "NAME")]
    /// Build only the specified bench target
    pub bench: Vec<String>,
    #[arg(long)]
    /// Build all targets that have `bench = true` set
    pub benches: bool,
    #[arg(long)]
    /// Build all targets
    pub all_targets: bool,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Print a JSON representation of the workspace manifest
    Manifest {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Print the manifest as JSON
        json: bool,
    },
    /// Inspect the content-addressable artifact store
    Store {
        #[command(subcommand)]
        cmd: StoreCmd,
    },
    /// Show rustc, store and index information
    Environment,
    /// Resolve dependencies and write `Updraft.lock`
    Resolve {
        /// Path to the workspace
        path: Option<PathBuf>,
    },
    /// Regenerate the lockfile from scratch
    GenerateLockfile {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(long)]
        /// Ignore `rust-version` requirements
        ignore_rust_version: bool,
        #[arg(long)]
        /// Treat crates published after this date as unavailable
        publish_time: Option<String>,
    },
    /// Display a tree visualization of the dependency graph
    Tree {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long, visible_alias = "max-depth", value_name = "DEPTH")]
        /// Maximum display depth of the dependency tree
        depth: Option<usize>,
        #[arg(short = 'i', long, value_name = "SPEC")]
        /// Show packages that depend on the specified package
        invert: Vec<String>,
        #[arg(long, value_name = "SPEC")]
        /// Do not show the specified package in the tree
        prune: Vec<String>,
        #[arg(short = 'e', long, value_delimiter = ',', value_name = "KINDS")]
        /// Dependency kinds to display (`normal`, `build`, `dev`)
        edges: Vec<String>,
        #[arg(long, value_parser = ["depth", "indent", "none"], default_value = "indent")]
        /// Change the prefix of each line of the tree
        prefix: String,
        #[arg(long, visible_alias = "all")]
        /// Do not deduplicate repeated dependencies
        no_dedupe: bool,
        #[arg(short = 'd', long, alias = "duplicate")]
        /// Show only duplicated dependencies
        duplicates: bool,
        #[arg(long, value_parser = ["utf8", "ascii"])]
        /// Character set to use in the tree (`utf8` or `ascii`)
        charset: Option<String>,
        #[arg(short = 'f', long, default_value = "{p}")]
        /// Format string for each line of the tree
        format: String,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Vec<String>,
        #[arg(long)]
        /// Select all packages in the workspace
        workspace: bool,
        #[arg(long)]
        /// Exclude packages from the selection
        exclude: Vec<String>,
        #[arg(short = 'F', long, value_delimiter = ',')]
        /// Features to activate
        features: Vec<String>,
        #[arg(long)]
        /// Activate all available features
        all_features: bool,
        #[arg(long)]
        /// Do not activate the `default` feature
        no_default_features: bool,
        #[arg(long)]
        /// Target triple or configuration
        target: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    #[command(visible_alias = "b")]
    /// Compile a local package and all of its dependencies
    Build {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long)]
        /// Check the package without producing binaries
        check: bool,
        #[arg(long, value_name = "PATH")]
        /// Copy compiled artifacts to this directory
        artifact_dir: Option<PathBuf>,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    #[command(visible_alias = "c")]
    /// Check a local package and all of its dependencies for errors
    Check {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    #[command(visible_alias = "t")]
    /// Execute all unit and integration tests and build examples of a local package
    Test {
        #[arg(value_name = "TESTNAME")]
        /// Name of the test target to run
        test_name: Option<String>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long)]
        /// Build tests without running them
        no_run: bool,
        #[arg(long)]
        /// Run all tests even if some fail
        no_fail_fast: bool,
        #[arg(long)]
        /// Test documentation examples
        doc: bool,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Execute all benchmarks of a local package
    Bench {
        #[arg(value_name = "BENCHNAME")]
        /// Name of the benchmark target to run
        bench_name: Option<String>,
        #[arg(long)]
        /// Build benchmarks without running them
        no_run: bool,
        #[arg(long)]
        /// Run all benchmarks even if some fail
        no_fail_fast: bool,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    #[command(visible_alias = "r")]
    /// Run a binary or example of the local package
    Run {
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long, value_name = "NAME")]
        /// Binary to run
        bin: Option<String>,
        #[arg(long, value_name = "NAME")]
        /// Example to run
        example: Option<String>,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    #[command(visible_alias = "d")]
    /// Build a package's documentation
    Doc {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Open the generated documentation in a browser
        open: bool,
        #[arg(long)]
        /// Do not build documentation for dependencies
        no_deps: bool,
        #[arg(long)]
        /// Include private items in the documentation
        document_private_items: bool,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long, value_parser = ["html", "json"])]
        /// Output format (`html` or `json`)
        output_format: Option<String>,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    /// Fetch dependencies of a package from the network
    Fetch {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Target triple or configuration
        target: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// Output the resolved dependencies of a package as JSON
    Metadata {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Do not include dependencies in the output
        no_deps: bool,
        #[arg(long, default_value_t = 1)]
        /// Format version of the JSON output
        format_version: u32,
        #[arg(long, value_name = "TRIPLE")]
        /// Resolve dependencies only for these platforms
        filter_platform: Vec<String>,
        #[arg(short = 'F', long, value_delimiter = ',')]
        /// Features to activate
        features: Vec<String>,
        #[arg(long)]
        /// Activate all available features
        all_features: bool,
        #[arg(long)]
        /// Do not activate the `default` feature
        no_default_features: bool,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// Print the location of the active `Cargo.toml` as JSON
    LocateProject {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Locate the workspace root instead
        workspace: bool,
        #[arg(long, value_name = "FMT", value_parser = ["json", "plain"], ignore_case = true)]
        /// Output format of the result (`json` or `plain`)
        message_format: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// DEPRECATED: print a JSON representation of a package manifest
    ReadManifest {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(long)]
        /// Accepted for compatibility; `read-manifest` has no dependencies
        no_deps: bool,
    },
    /// Display information about a package
    Info {
        #[arg(value_name = "SPEC")]
        /// Package specification to look up
        spec: String,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
    },
    /// Print a fully qualified package specification
    Pkgid {
        /// Package specification to resolve
        spec: Option<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// DEPRECATED: check the correctness of a crate manifest
    VerifyProject {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    #[command(args_conflicts_with_subcommands = true)]
    /// Inspect and modify configuration values
    Config {
        #[command(subcommand)]
        sub: Option<ConfigSubcmd>,
        /// Configuration key
        key: Option<String>,
        #[arg(long)]
        /// Apply to the global configuration instead of the project one
        global: bool,
        #[arg(long)]
        /// Set a configuration value (`KEY=VALUE`)
        set: Option<String>,
        #[arg(long)]
        /// Remove a configuration key
        unset: Option<String>,
        #[arg(long)]
        /// Print the value as JSON
        json: bool,
        /// Path to the workspace
        path: Option<PathBuf>,
    },
    /// Add dependencies to a Cargo.toml manifest file
    Add {
        #[arg(value_name = "DEP_ID")]
        /// Dependency specification (`CRATE` or `CRATE@VERSION`)
        crates: Vec<String>,
        #[arg(long)]
        /// Use dev-dependencies
        dev: bool,
        #[arg(long)]
        /// Use build-dependencies
        build: bool,
        #[arg(long)]
        /// Version requirement of the dependency
        version: Option<String>,
        #[arg(short = 'F', long, value_delimiter = ',')]
        /// Features to activate
        features: Vec<String>,
        #[arg(long)]
        /// Do not activate the `default` feature
        no_default_features: bool,
        #[arg(long)]
        /// Activate the `default` feature
        default_features: bool,
        #[arg(long, value_name = "NAME")]
        /// Path base for the dependency (`workspace` or a `[path-bases]` name)
        base: Option<String>,
        #[arg(long)]
        /// Mark the dependency as optional
        optional: bool,
        #[arg(long)]
        /// Mark the dependency as not optional
        no_optional: bool,
        #[arg(long, conflicts_with_all = ["dev", "build"])]
        /// Mark the dependency as public (unstable in cargo)
        public: bool,
        #[arg(long, conflicts_with_all = ["dev", "build"], overrides_with = "public")]
        /// Mark the dependency as private (unstable in cargo)
        no_public: bool,
        #[arg(long)]
        /// Rename the dependency
        rename: Option<String>,
        #[arg(long, value_name = "PATH")]
        /// Filesystem path to the local crate to add
        path: Option<PathBuf>,
        #[arg(long)]
        /// Git repository URL
        git: Option<String>,
        #[arg(long)]
        /// Git branch to use
        branch: Option<String>,
        #[arg(long)]
        /// Git tag to use
        tag: Option<String>,
        #[arg(long)]
        /// Git revision to use
        rev: Option<String>,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Target triple or configuration
        target: Option<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(short = 'n', long)]
        /// Do not write the manifest; only report what would change
        dry_run: bool,
        #[arg(long)]
        /// Ignore `rust-version` requirements
        ignore_rust_version: bool,
    },
    #[command(visible_alias = "rm")]
    /// Remove dependencies from a Cargo.toml manifest file
    Remove {
        #[arg(value_name = "DEP_ID", required = true)]
        /// Dependencies to remove
        dependencies: Vec<String>,
        #[arg(long)]
        /// Use dev-dependencies
        dev: bool,
        #[arg(long)]
        /// Use build-dependencies
        build: bool,
        #[arg(long)]
        /// Target triple or configuration
        target: Option<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
    },
    /// Update dependencies as recorded in the local lockfile
    Update {
        #[arg(value_name = "SPEC")]
        /// Packages to update
        specs: Vec<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to update
        package: Vec<String>,
        #[arg(long)]
        /// Update a package to this exact version
        precise: Option<String>,
        #[arg(long, alias = "aggressive")]
        /// Update dependencies recursively
        recursive: bool,
        #[arg(short = 'w', long)]
        /// Select all packages in the workspace
        workspace: bool,
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(long)]
        /// Ignore `rust-version` requirements
        ignore_rust_version: bool,
    },
    #[command(args_conflicts_with_subcommands = true)]
    /// Remove artifacts that updraft has generated in the past
    Clean {
        #[command(subcommand)]
        sub: Option<CleanSubcmd>,
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long)]
        /// Profile to use
        profile: Option<String>,
        #[arg(long)]
        /// Directory for generated artifacts
        target_dir: Option<PathBuf>,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Vec<String>,
        #[arg(long)]
        /// Select all packages in the workspace
        workspace: bool,
        #[arg(long)]
        /// Remove documentation artifacts
        doc: bool,
        #[arg(long)]
        /// Target triple whose artifacts should be removed
        target: Option<String>,
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// Start the resolution daemon
    Daemon,
    /// Stop the resolution daemon
    DaemonStop,
    /// Collect unreferenced blobs from the store
    Gc,
    /// Show version information
    Version,
    /// Check files with clippy (requires `cargo-clippy` in PATH)
    Clippy {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Format files with rustfmt (requires `cargo-fmt` in PATH)
    Fmt {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Check formatting instead of writing files
        check: bool,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Automatically fix lint warnings reported by rustc
    Fix {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Fix the edition of the package
        edition: bool,
        #[arg(long)]
        /// Fix code to match the current edition's idioms
        edition_idioms: bool,
        #[arg(long)]
        /// Fix code even if it does not compile
        broken_code: bool,
        #[arg(long)]
        /// Allow fixing a dirty working directory
        allow_dirty: bool,
        #[arg(long)]
        /// Allow fixing files with staged changes
        allow_staged: bool,
        #[arg(long)]
        /// Allow fixing without version control
        allow_no_vcs: bool,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Run a binary or test with miri
    Miri {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Create a new updraft package in an existing directory
    Init {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Create a library package
        lib: bool,
        #[arg(long)]
        /// Create a binary package
        bin: bool,
        #[arg(long)]
        /// Package name
        name: Option<String>,
        #[arg(long)]
        /// Edition to use
        edition: Option<String>,
        #[arg(long)]
        /// Version control system to use
        vcs: Option<String>,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
    },
    /// Create a new updraft package at `<path>`
    New {
        /// Path to the workspace
        path: PathBuf,
        #[arg(long)]
        /// Create a library package
        lib: bool,
        #[arg(long)]
        /// Create a binary package
        bin: bool,
        #[arg(long)]
        /// Package name
        name: Option<String>,
        #[arg(long)]
        /// Edition to use
        edition: Option<String>,
        #[arg(long)]
        /// Version control system to use
        vcs: Option<String>,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
    },
    /// Install a Rust binary
    Install {
        #[arg(value_name = "CRATE[@<VER>]")]
        /// Crate to install (`CRATE[@VERSION]`)
        crates: Vec<String>,
        #[arg(long, alias = "vers")]
        /// Version requirement
        version: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Git repository URL
        git: Option<String>,
        #[arg(long)]
        /// Git branch to use
        branch: Option<String>,
        #[arg(long)]
        /// Git tag to use
        tag: Option<String>,
        #[arg(long)]
        /// Git revision to use
        rev: Option<String>,
        #[arg(long, value_name = "PATH")]
        /// Install from a local path instead of a registry or git source
        path: Option<PathBuf>,
        #[arg(short = 'f', long)]
        /// Force reinstalling an already installed crate
        force: bool,
        #[arg(long)]
        /// Installation root
        root: Option<PathBuf>,
        #[arg(long)]
        /// List installed crates
        list: bool,
        #[arg(long)]
        /// Do not track installed crates for later uninstall
        no_track: bool,
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
        #[arg(long)]
        /// Install a debug build
        debug: bool,
        #[arg(long, value_name = "NAME")]
        /// Binary to install
        bin: Vec<String>,
        #[arg(long)]
        /// Install all binaries
        bins: bool,
        #[arg(long, value_name = "NAME")]
        /// Example to install
        example: Vec<String>,
        #[arg(long)]
        /// Install all examples
        examples: bool,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    /// Remove a Rust binary
    Uninstall {
        #[arg(value_name = "SPEC")]
        /// Crate to uninstall
        specs: Vec<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to uninstall
        package: Vec<String>,
        #[arg(long)]
        /// Installation root
        root: Option<PathBuf>,
        #[arg(long, value_name = "NAME")]
        /// Binary to uninstall
        bin: Vec<String>,
    },
    /// Log in to a registry
    Login {
        /// Authentication token
        token: Option<String>,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Remove an API token from the registry locally
    Logout {
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
    },
    /// Manage the owners of a crate on the registry
    Owner {
        #[arg(value_name = "CRATE")]
        /// Crate whose owners are managed
        crate_name: Option<String>,
        #[arg(short = 'a', long)]
        /// Add users as owners
        add: Vec<String>,
        #[arg(short = 'r', long)]
        /// Remove users from the owners
        remove: Vec<String>,
        #[arg(short = 'l', long)]
        /// List all owners of the crate
        list: bool,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
        #[arg(long)]
        /// Authentication token
        token: Option<String>,
    },
    /// Upload a package to the registry
    Publish {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
        #[arg(long)]
        /// Allow publishing with a dirty working directory
        allow_dirty: bool,
        #[arg(long)]
        /// Do not verify the package before publishing
        no_verify: bool,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
        #[arg(long)]
        /// Authentication token
        token: Option<String>,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    /// Search packages in the registry (default: crates.io)
    Search {
        /// Search query
        query: String,
        #[arg(long, default_value_t = 10)]
        /// Maximum number of results to show
        limit: usize,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
    },
    /// Remove a pushed crate from the index
    Yank {
        #[arg(value_name = "CRATE")]
        /// Crate to yank
        crate_name: Option<String>,
        #[arg(long = "version", alias = "vers", value_name = "VERSION")]
        /// Version to yank or unyank
        version_flag: Option<String>,
        #[arg(value_name = "VERSION")]
        /// Version to yank or unyank
        version_pos: Option<String>,
        #[arg(long)]
        /// Unyank the version instead
        undo: bool,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
        #[arg(long)]
        /// Authentication token
        token: Option<String>,
    },
    /// Assemble the local package into a distributable tarball
    Package {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Allow a dirty working directory
        allow_dirty: bool,
        #[arg(short = 'l', long)]
        /// List files that would be packaged
        list: bool,
        #[arg(long)]
        /// Skip verification
        no_verify: bool,
        #[arg(long)]
        /// Do not include metadata in the archive
        no_metadata: bool,
        #[arg(long)]
        /// Do not include the lockfile in the archive
        exclude_lockfile: bool,
        #[arg(long)]
        /// Registry to use
        registry: Option<String>,
        #[arg(long)]
        /// Registry index URL
        index: Option<String>,
        #[command(flatten)]
        common: CommonBuildArgs,
    },
    /// Vendor all dependencies for a project locally
    Vendor {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Do not remove vendored directories before writing
        no_delete: bool,
        #[arg(long)]
        /// Include the version in vendored directory names
        versioned_dirs: bool,
        #[arg(short = 's', long = "sync")]
        /// TOML file describing additional sources to sync
        sync: Vec<PathBuf>,
        #[arg(long)]
        /// Respect `[source]` replacement configuration
        respect_source_config: bool,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    #[command(args_conflicts_with_subcommands = true)]
    /// Generate and display various kinds of reports
    Report {
        #[command(subcommand)]
        sub: Option<ReportSubcmd>,
        /// Path to the workspace
        path: Option<PathBuf>,
    },
    /// Compile a package, and pass extra options to the compiler
    Rustc {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long, value_delimiter = ',', value_name = "CRATE-TYPE")]
        /// Comma separated list of crate types for the compiler to emit
        crate_type: Vec<String>,
        #[arg(long, value_name = "INFO")]
        /// Output compiler information without compiling (`cfg`, `target-list`, ...)
        print: Option<String>,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    /// Build a package's documentation, using specified custom flags
    Rustdoc {
        /// Path to the workspace
        path: Option<PathBuf>,
        #[arg(long)]
        /// Open in a browser
        open: bool,
        #[arg(short = 'r', long)]
        /// Build artifacts in release mode, with optimizations
        release: bool,
        #[arg(long, value_parser = ["html", "json"])]
        /// Output format (`html` or `json`)
        output_format: Option<String>,
        #[command(flatten)]
        targets: TargetSelectionArgs,
        #[command(flatten)]
        common: CommonBuildArgs,
        #[arg(last = true)]
        /// Arguments passed to the executable
        args: Vec<String>,
    },
    #[command(visible_alias = "h")]
    /// Help about any command (same as `updraft <command> --help`)
    Help {
        /// Command to show help for
        command: Option<String>,
    },
    /// REMOVED: this command has been removed
    GitCheckout {
        /// Git repository URL to check out
        url: String,
    },
    #[command(external_subcommand)]
    /// Run an external `updraft-*` or `cargo-*` subcommand
    External(Vec<OsString>),
}

#[derive(Debug, Subcommand)]
pub enum ConfigSubcmd {
    /// Inspect a configuration value
    Get {
        /// Configuration key
        key: Option<String>,
        #[arg(long, value_parser = ["toml", "json"], default_value = "toml")]
        /// Output format of the value (`toml` or `json`)
        format: String,
        #[arg(long)]
        /// Show where each value was defined
        show_origin: bool,
        #[arg(long, value_parser = ["yes", "no"], default_value = "yes")]
        /// Show merged configuration (`yes` or `no`)
        merged: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum CleanSubcmd {
    /// Collect unreferenced store entries
    Gc {
        #[arg(short = 'n', long)]
        /// Do not write changes; only report what would change
        dry_run: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReportSubcmd {
    #[command(alias = "future-incompat")]
    /// Display a report of future incompatibilities
    FutureIncompatibilities {
        #[arg(long)]
        /// Report identifier
        id: Option<String>,
        #[arg(short = 'p', long = "package")]
        /// Package to select
        package: Option<String>,
    },
    /// Display a report of build timings
    Timings {
        #[arg(long)]
        /// Open in a browser
        open: bool,
        #[arg(long)]
        /// Report identifier
        id: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// Display recent build sessions
    Sessions {
        #[arg(long, default_value_t = 10)]
        /// Maximum number of sessions to show
        limit: u64,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
    /// Display a report of unit rebuilds
    Rebuilds {
        #[arg(long)]
        /// Report identifier
        id: Option<String>,
        #[arg(short = 'm', long)]
        /// Path to the manifest file
        manifest_path: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum StoreCmd {
    /// Print the root path of the store
    Path,
    /// Store a file in the CAS and print its hash
    Put { file: PathBuf },
    /// Copy a CAS entry to a file
    Get { hash: String, out: PathBuf },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// `clap`'s debug assertions walk the whole (fairly large) command tree
    /// recursively; the default 2 MiB test-thread stack is not always enough.
    fn with_big_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn cli_definition_is_valid() {
        with_big_stack(|| Cli::command().debug_assert());
    }

    #[test]
    fn parses_cargo_compat_flags() {
        with_big_stack(|| {
            let all = Cli::try_parse_from(["updraft", "build", "--all"]).unwrap();
            assert!(matches!(
                all.command,
                Some(Cmd::Build { common, .. }) if common.workspace
            ));

            let print = Cli::try_parse_from(["updraft", "rustc", "--print", "cfg"]).unwrap();
            assert!(matches!(
                print.command,
                Some(Cmd::Rustc { print: Some(info), .. }) if info == "cfg"
            ));

            let unstable =
                Cli::try_parse_from(["updraft", "-Z", "unstable-options", "version"]).unwrap();
            assert_eq!(unstable.unstable, ["unstable-options"]);
        });
    }

    #[test]
    fn parses_dual_config_and_report_and_clean() {
        with_big_stack(|| {
            let c1 =
                Cli::try_parse_from(["updraft", "config", "get", "build.jobs", "--format", "json"])
                    .unwrap();
            assert!(matches!(
                c1.command,
                Some(Cmd::Config {
                    sub: Some(ConfigSubcmd::Get { .. }),
                    ..
                })
            ));

            let c2 = Cli::try_parse_from(["updraft", "config", "--set", "build.jobs=4"]).unwrap();
            assert!(matches!(
                c2.command,
                Some(Cmd::Config {
                    sub: None,
                    set: Some(_),
                    ..
                })
            ));

            let r1 = Cli::try_parse_from(["updraft", "report", "future-incompat"]).unwrap();
            assert!(matches!(
                r1.command,
                Some(Cmd::Report {
                    sub: Some(ReportSubcmd::FutureIncompatibilities { .. }),
                    ..
                })
            ));

            let r2 = Cli::try_parse_from(["updraft", "report", "."]).unwrap();
            assert!(matches!(
                r2.command,
                Some(Cmd::Report {
                    sub: None,
                    path: Some(_),
                    ..
                })
            ));

            let cl = Cli::try_parse_from(["updraft", "clean", "gc"]).unwrap();
            assert!(matches!(
                cl.command,
                Some(Cmd::Clean {
                    sub: Some(CleanSubcmd::Gc { .. }),
                    ..
                })
            ));
        });
    }
}
