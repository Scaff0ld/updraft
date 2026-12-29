//! Canonical hash of the inputs of a compilation unit.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Fingerprint {
    pub hex: String,
}

#[derive(Debug, Default)]
pub struct FingerprintBuilder {
    hasher: blake3::Hasher,
}

impl FingerprintBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Prefixes the length to avoid concatenation collisions (`ab|c` vs `a|bc`).
    pub fn str(&mut self, value: &str) -> &mut Self {
        self.hasher.update(&(value.len() as u64).to_le_bytes());
        self.hasher.update(value.as_bytes());
        self
    }

    pub fn path(&mut self, path: &Path, base: &Path) -> &mut Self {
        let relative = path.strip_prefix(base).unwrap_or(path);
        let normalized = relative.to_string_lossy().replace('\\', "/");
        self.str(&normalized)
    }

    pub fn boolean(&mut self, value: bool) -> &mut Self {
        self.hasher.update(&[u8::from(value)]);
        self
    }

    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        self.hasher.update(&(value.len() as u64).to_le_bytes());
        self.hasher.update(value);
        self
    }

    pub fn finish(self) -> Fingerprint {
        Fingerprint {
            hex: self.hasher.finalize().to_hex().to_string(),
        }
    }
}
