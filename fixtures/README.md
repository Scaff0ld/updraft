# Test projects for updraft

Each directory is standalone. From the repository root, run one with:

```bash
cd fixtures/01-cfg-target
cargo run --offline --quiet --manifest-path ../../Cargo.toml -- resolve --offline
cargo run --offline --quiet --manifest-path ../../Cargo.toml -- build --offline
```

## Final results (updraft vs cargo)

| Project | What it tests | Cargo | Updraft |
|---|---|---|---|
| `01-cfg-target` | target cfgs + `cfg(windows)` dependency | OK | OK, same output |
| `02-build-dep-env` | `DEP_<links>_<key>` from a dependency's build script | OK | OK, same output |
| `03-rerun-env` | `rerun-if-env-changed=GREETING` | `one → two → three` | `one → two → three` |
| `04-proc-macro-features` | proc-macro + features | OK | OK, same output |
| `05-feature-unification` | two crates enabling different features of a shared dependency | OK | OK (`unified: ["a", "b"]`) |

Fixes that made the fixtures pass:

- `DEP_*` now uses the package's `links` value (not the build-script target name) and is propagated to dependent build scripts via scheduling edges in `UnitGraph`.
- `rerun-if-env-changed` is recorded in the build script output; its value enters the build script's fingerprint (via `source-cache.json`) and the fingerprints of its dependents.
- Output binary name: the manifest target name is used (`rerun-env.exe`), not the normalized crate name (`rerun_env.exe`).
- The plan version moved to v2: when the `UnitGraph` schema changes, stale plans are discarded automatically.

If you change the graph schema, bump the `PLAN` constant in `src/cache_version.rs` so old plans with defaulted fields are not reused.
