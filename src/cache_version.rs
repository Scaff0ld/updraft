//! Cache namespace versions — the single place to bump when generated data
//! would otherwise be reused under different rules.

/// `plan.json`: the already resolved `Resolve` + `UnitGraph`.
pub const PLAN: &str = "updraft-plan-v4";

/// `source-cache.json`: metadata signature (mtime, size) -> content hash.
pub const SOURCE_CACHE: &str = "updraft-source-cache-v1";

/// Fingerprint of a compilation unit. Bump when the set of hashed inputs
/// changes (rustc, RUSTFLAGS, watched env vars, dependencies, ...).
pub const UNIT: &str = "updraft-unit-v13";

/// rustc incremental data directory namespace.
pub const INCREMENTAL: &str = "updraft-incremental-v1";

/// On-disk layout of the store (`~/.updraft/store/<layout>`).
pub const STORE_DIR: &str = "v1";

/// On-disk layout of the artifact cache (`~/.updraft/cache/<layout>`).
pub const CACHE_DIR: &str = "v1";

/// Version of the serialized `Updraft.lock`.
pub const LOCKFILE: u32 = 1;
