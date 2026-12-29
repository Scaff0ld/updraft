//! Host platform and a minimal `cfg(...)` evaluator.
//!
//! `[target.'cfg(...)'.dependencies]` blocks decide whether a dependency
//! enters the graph.

use std::process::Command;

use anyhow::{Result, anyhow};
use semver::Version;

#[derive(Debug, Clone)]
pub struct Platform {
    pub triple: String,
    pub arch: String,
    pub os: String,
    pub env: String,
    pub rust_version: Version,
}

impl Platform {
    pub fn host() -> Result<Self> {
        let output = Command::new("rustc").arg("-vV").output()?;
        if !output.status.success() {
            return Err(anyhow!("`rustc -vV` failed"));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut triple = None;
        let mut release = None;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("host: ") {
                triple = Some(value.trim().to_owned());
            } else if let Some(value) = line.strip_prefix("release: ") {
                release = Some(value.trim().to_owned());
            }
        }
        let triple = triple.ok_or_else(|| anyhow!("`rustc -vV` did not report a host"))?;
        let release = release.ok_or_else(|| anyhow!("`rustc -vV` did not report a release"))?;
        let parts: Vec<&str> = triple.split('-').collect();
        let arch = parts.first().copied().unwrap_or("unknown").to_owned();
        let os = parts.get(2).copied().unwrap_or("unknown").to_owned();
        let env = parts.last().copied().unwrap_or("").to_owned();

        Ok(Self {
            triple,
            arch,
            os,
            env,
            rust_version: Version::parse(&release)?,
        })
    }

    /// Host-derived platform metadata for an explicit `--target` triple.
    pub fn for_target(triple: &str) -> Result<Self> {
        let host = Self::host()?;
        let parts: Vec<&str> = triple.split('-').collect();
        Ok(Self {
            triple: triple.to_owned(),
            arch: parts.first().copied().unwrap_or("unknown").to_owned(),
            os: parts.get(2).copied().unwrap_or("unknown").to_owned(),
            env: parts.last().copied().unwrap_or("").to_owned(),
            rust_version: host.rust_version,
        })
    }

    pub fn family(&self) -> &'static str {
        if self.os == "windows" {
            "windows"
        } else {
            "unix"
        }
    }
}

/// Accepts `1.70` / `1.70.0` style versions, as `rust-version` allows.
pub fn parse_loose_version(text: &str) -> Option<Version> {
    let mut parts: Vec<&str> = text.trim().split('.').collect();
    while parts.len() < 3 {
        parts.push("0");
    }
    Version::parse(&parts.join(".")).ok()
}

pub fn eval_cfg(expression: &str, platform: &Platform) -> bool {
    // An unrecognised expression is preserved: include the item rather than
    // silently dropping it. `None` means "unknown" and is resolved to `true`
    // only here, at the top level.
    eval_cfg_opt(expression, platform).unwrap_or(true)
}

fn eval_cfg_opt(expression: &str, platform: &Platform) -> Option<bool> {
    let mut expr = expression.trim();
    if let Some(inner) = expr.strip_prefix("cfg(").and_then(|s| s.strip_suffix(')')) {
        expr = inner.trim();
    }

    if let Some(inner) = call(expr, "not") {
        // Do not turn an unknown cfg into `false` by negating it: e.g.
        // `not(rustix_use_libc)` must stay "unknown" so the guarded
        // dependency is kept. Known cfgs are negated as usual.
        return eval_cfg_opt(inner, platform).map(|value| !value);
    }
    if let Some(inner) = call(expr, "all") {
        let items = split_top(inner);
        return Some(
            items
                .iter()
                .all(|item| eval_cfg_opt(item, platform).unwrap_or(true)),
        );
    }
    if let Some(inner) = call(expr, "any") {
        let items = split_top(inner);
        return Some(
            items
                .iter()
                .any(|item| eval_cfg_opt(item, platform).unwrap_or(true)),
        );
    }

    match expr {
        "unix" => return Some(platform.family() == "unix"),
        "windows" => return Some(platform.os == "windows"),
        _ => {}
    }
    if let Some(value) = value_of(expr, "target_os") {
        return Some(value == platform.os);
    }
    if let Some(value) = value_of(expr, "target_arch") {
        return Some(value == platform.arch);
    }
    if let Some(value) = value_of(expr, "target_env") {
        return Some(value == platform.env);
    }
    if let Some(value) = value_of(expr, "target_family") {
        return Some(value == platform.family());
    }
    None
}

fn call<'a>(expr: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}(");
    expr.strip_prefix(&prefix).and_then(|s| s.strip_suffix(')'))
}

fn value_of<'a>(expr: &'a str, key: &str) -> Option<&'a str> {
    let prefix = format!("{key} = \"");
    expr.strip_prefix(&prefix).and_then(|s| s.strip_suffix('"'))
}

fn split_top(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quoted = false;
    let mut start = 0usize;
    for (i, ch) in input.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(input[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(input[start..].trim());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn cfg_eval() {
        let p = platform();
        assert!(eval_cfg("cfg(unix)", &p));
        assert!(!eval_cfg("cfg(windows)", &p));
        assert!(eval_cfg("cfg(not(windows))", &p));
        assert!(eval_cfg("cfg(all(unix, not(target_os = \"macos\")))", &p));
        assert!(!eval_cfg("cfg(any(windows, target_os = \"macos\"))", &p));
        assert!(eval_cfg("cfg(target_arch = \"x86_64\")", &p));
        assert!(eval_cfg("cfg(feature = \"unknown\")", &p));
    }

    #[test]
    fn unknown_cfg_survives_negation() {
        let p = platform();
        assert!(eval_cfg("cfg(not(rustix_use_libc))", &p));
        assert!(eval_cfg(
            "cfg(all(not(rustix_use_libc), not(miri), target_os = \"linux\"))",
            &p
        ));
        assert!(!eval_cfg("cfg(not(unix))", &p));
        assert!(eval_cfg("cfg(not(windows))", &p));
        assert!(!eval_cfg(
            "cfg(all(not(windows), target_os = \"macos\"))",
            &p
        ));
    }
}
