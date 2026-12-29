# Updraft

[![crates.io](https://img.shields.io/crates/v/updraft.svg)](https://crates.io/crates/updraft)
[![CI](https://github.com/Scaff0ld/updraft/actions/workflows/ci.yml/badge.svg)](https://github.com/Scaff0ld/updraft/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

A **cache-first** drop-in for Cargo: same commands, same `Cargo.toml`, a much faster engine.

Updraft compiles with `rustc` directly and stores every unit in a shared content-addressable store. Warm builds run **no compilation at all** — only file stats and hardlinks. Think pnpm/bun for Rust: identical interface, different engine.

## Why Updraft

- **Global CAS**: artifacts are shared across all workspaces via hardlinks. Compile a crate once, reuse it everywhere.
- **Dependency-driven scheduler**: units start as soon as their last dependency finishes, with prioritization of units that unlock more work.
- **Cached plan & resolve**: warm builds skip the sparse index and both solver passes. Optional daemon keeps the resolve in memory.
- **Remote prefetch**: with `UPDRAFT_REMOTE_CACHE`, a fresh checkout pulls all available artifacts in parallel before rustc starts.
- **Cargo-compatible**: same commands, flags, manifests, `--message-format=json` events and a `Cargo.lock`-format lockfile.

## Benchmarks

Measured on Linux (`Intel Core i3-4100M @ 2.50GHz`) building `updraft` itself (147 units, debug profile):

| Scenario | `cargo build` | `updraft build` | Speedup |
| :--- | :---: | :---: | :---: |
| **Cold build** (empty cache & `target/`) | `89.8s` | `75.7s` | **1.19x** |
| **Dependency cache hit** (140 cached, 7 local compiled) | `91.2s` | `45.7s` | **2.00x** |
| **Fresh `target/`** (warm global CAS, 147 cached, 0 compiled) | `101.1s` | `23.0s` | **4.40x** |


## Install

```bash
cargo install updraft
```

Or grab a prebuilt binary (Linux, macOS, Windows) from [GitHub Releases](https://github.com/Scaff0ld/updraft/releases).

From a checkout: `cargo install --path .`

## Quick start

```bash
cd a-cool-project
updraft generate-lockfile    # writes Updraft.lock (Cargo.lock format)
updraft build                # -> target/updraft/debug/
updraft test
updraft run
```

Everything else works like Cargo: `check`, `bench`, `doc`, `add`, `remove`, `update`, `tree`, `clean`, `fetch`, `metadata`, `install`, `package`, `publish`, aliases (`b`, `c`, `t`, `r`, `d`, `rm`), external plugins (`cargo-*`), `.updraft/config.toml` and `UPDRAFT_*` env vars. Run `updraft --help` or `updraft help <command>` for details.

You can switch back to `cargo build` at any time: `Cargo.lock` is untouched and `Updraft.lock` is readable by Cargo.

## Differences from Cargo

Only engine and naming — not interface:

| Cargo | Updraft |
|---|---|
| `Cargo.lock` | `Updraft.lock` (same TOML format) |
| `target/<profile>` | `target/updraft/<profile>` |
| `.cargo/config.toml`, `CARGO_*` | `.updraft/config.toml`, `UPDRAFT_*` |
| fingerprint cache | content-addressable store + hardlinks |

Options that are unstable in Cargo are stable here: `artifact = ["bin", "cdylib", ...]` dependencies (with `CARGO_BIN_FILE_*` / `CARGO_BIN_DIR_*`), `doc-scrape-examples`, `add --base` and `rustc --print`. Cargo's other `-Z` flags are not supported.

## Build output

Builds show a live line with the current unit and a bar; a receipt summarises cache hits, compiled units and phase times. Glyphs encode cache state: `◈` cached, `↻` compiling, `◇` checking, `⇩` fetching, `▶` running. Progress goes to stderr. `updraft -q`/`-v` control verbosity; `UPDRAFT_UI=ascii` disables Unicode.

`updraft build --timings` writes a color-coded HTML timeline to `target/updraft/debug/timings/updraft-timing.html`. Per-build summaries live in `target/updraft/sessions/` (`updraft report sessions|timings|rebuilds`).

## Remote cache

Set `UPDRAFT_REMOTE_CACHE=/shared/path` to share artifacts across machines or CI. Warm builds publish missing entries automatically; cold builds pull them in parallel before any rustc starts. `UPDRAFT_NO_PREFETCH=1` skips the prepass.

## Environment

| Variable | Effect |
|---|---|
| `UPDRAFT_HOME` | store root (default `~/.updraft`) |
| `UPDRAFT_REMOTE_CACHE` | shared artifact directory |
| `UPDRAFT_NO_CACHE` | force a full rebuild |
| `UPDRAFT_INCREMENTAL` | opt into rustc incremental compilation (off by default) |
| `UPDRAFT_COLOR` | `always`, `never`, `auto` |
| `UPDRAFT_UI` | `ascii` for plain progress characters |
| `UPDRAFT_INDEX_MAX_AGE` | sparse-index freshness in seconds (default 300) |

## Development

```bash
cargo test   # or `updraft test`
```

Tests run offline with local path dependencies and a fake sparse-index cache. See `tests/` for behavior, resolver and CLI compatibility suites.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
