//! Future-incompatibility reports (`--future-incompat-report`, `updraft report
//! future-incompatibilities`).

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const REPORT_PREAMBLE: &str = "\
The following warnings were discovered during the build. These warnings are an
indication that the packages contain code that will become an error in a
future release of Rust. These warnings typically cover changes to close
soundness problems, unintended or undocumented behavior, or critical problems
that cannot be fixed in a backwards-compatible fashion, and are not expected
to be in wide use.

Each warning should contain a link for more information on what the warning
means and how to resolve it.
";

const ON_DISK_VERSION: u32 = 0;
const FILE_NAME: &str = ".future-incompat-report.json";
const MAX_REPORTS: usize = 5;

/// One future-incompat diagnostic emitted by rustc for a package.
#[derive(Debug, Clone)]
pub struct Item {
    /// `name@version`.
    pub spec: String,
    /// Human readable package id (`name v1.2.3`).
    pub display: String,
    /// `false` for workspace/path packages.
    pub external: bool,
    pub repository: Option<String>,
    pub rendered: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct OnDiskReports {
    version: u32,
    next_id: u32,
    reports: Vec<OnDiskReport>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OnDiskReport {
    id: u32,
    suggestion_message: String,
    per_package: BTreeMap<String, String>,
}

impl Default for OnDiskReports {
    fn default() -> Self {
        Self {
            version: ON_DISK_VERSION,
            next_id: 1,
            reports: Vec::new(),
        }
    }
}

impl OnDiskReports {
    pub fn path(updraft_dir: &Path) -> PathBuf {
        updraft_dir.join(FILE_NAME)
    }

    pub fn load(updraft_dir: &Path) -> Result<Self> {
        let path = Self::path(updraft_dir);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("no reports are currently available")
            }
            Err(error) => return Err(error).context("failed to read report"),
        };
        let reports: Self = serde_json::from_str(&text).context("failed to load report")?;
        if reports.version != ON_DISK_VERSION {
            bail!("unable to read reports; reports were saved from a future version of updraft");
        }
        Ok(reports)
    }

    pub fn last_id(&self) -> Option<u32> {
        self.reports.last().map(|report| report.id)
    }

    fn has_report(&self, per_package: &BTreeMap<String, String>) -> Option<u32> {
        self.reports
            .iter()
            .find(|existing| &existing.per_package == per_package)
            .map(|report| report.id)
    }

    fn save(
        mut self,
        updraft_dir: &Path,
        suggestion: String,
        per_package: BTreeMap<String, String>,
    ) -> u32 {
        if let Some(existing) = self.has_report(&per_package) {
            return existing;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.reports.push(OnDiskReport {
            id,
            suggestion_message: suggestion,
            per_package,
        });
        if self.reports.len() > MAX_REPORTS {
            self.reports.remove(0);
        }
        let write = || -> Result<()> {
            fs::create_dir_all(updraft_dir)?;
            fs::write(Self::path(updraft_dir), serde_json::to_vec(&self)?)?;
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("warning: failed to write on-disk future incompatible report: {error:#}");
        }
        id
    }

    /// The text `report future-incompatibilities` prints after the preamble.
    pub fn get_report(&self, id: u32, package: Option<&str>) -> Result<String> {
        let report = self
            .reports
            .iter()
            .find(|report| report.id == id)
            .ok_or_else(|| {
                let available: Vec<String> =
                    self.reports.iter().map(|r| r.id.to_string()).collect();
                anyhow::anyhow!(
                    "could not find report with ID {id}\nAvailable IDs are: {}",
                    available.join(", ")
                )
            })?;
        let mut text = report.suggestion_message.clone();
        text.push('\n');
        let body = match package {
            Some(package) => report
                .per_package
                .get(package)
                .ok_or_else(|| {
                    let available: Vec<&str> =
                        report.per_package.keys().map(String::as_str).collect();
                    anyhow::anyhow!(
                        "could not find package with ID `{package}`\n\nAvailable packages are: {}\n\nOmit the `--package` flag to display a report for all packages",
                        available.join(", ")
                    )
                })?
                .clone(),
            None => report
                .per_package
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n"),
        };
        text.push_str(&body);
        Ok(text)
    }
}

fn render(items: &[Item]) -> BTreeMap<String, String> {
    let mut report: BTreeMap<String, String> = BTreeMap::new();
    let mut seen: BTreeMap<&str, ()> = BTreeMap::new();
    for item in items {
        let entry = report.entry(item.spec.clone()).or_default();
        if seen.insert(&item.spec, ()).is_none() {
            entry.push_str(&format!(
                "The package `{}` currently triggers the following future incompatibility lints:\n",
                item.display
            ));
        }
        for line in item.rendered.lines() {
            entry.push_str(&format!("> {line}\n"));
        }
    }
    report
}

/// Saves the report and prints cargo's warning. `explicit` is true when the
/// user passed `--future-incompat-report`.
pub fn save_and_display(updraft_dir: &Path, items: &[Item], explicit: bool) {
    if items.is_empty() {
        if explicit {
            eprintln!("note: 0 dependencies had future-incompatible warnings");
        }
        return;
    }
    let current = OnDiskReports::load(updraft_dir).unwrap_or_default();
    let rendered = render(items);
    let report_id = current.has_report(&rendered).unwrap_or(current.next_id);

    let mut packages: BTreeMap<&str, &Item> = BTreeMap::new();
    for item in items {
        packages.entry(&item.spec).or_insert(item);
    }
    let all_local = items.iter().all(|item| !item.external);

    let mut suggestions: Vec<String> = Vec::new();
    if !all_local {
        let upstream = packages
            .values()
            .map(|item| {
                format!(
                    "  - {spec}\n  - repository: {url}\n  - detailed warning command: `updraft report future-incompatibilities --id {report_id} --package {spec}`",
                    spec = item.spec,
                    url = item.repository.as_deref().unwrap_or("<not found>"),
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        suggestions.push(
            "update to a newer version to see if the issue has been fixed (`updraft update`)"
                .to_owned(),
        );
        suggestions.push(format!(
            "ensure the maintainers know of this problem (e.g. creating a bug report if needed)\nor even helping with a fix (e.g. by creating a pull request)\n{upstream}"
        ));
        suggestions.push(
            "use your own version of the dependency with the `[patch]` section in `Cargo.toml`\nFor more information, see:\nhttps://doc.rust-lang.org/cargo/reference/overriding-dependencies.html#the-patch-section"
                .to_owned(),
        );
    }
    let suggestion_message = if suggestions.is_empty() {
        String::new()
    } else {
        let mut message =
            String::from("to solve this problem, you can try the following approaches:\n");
        for suggestion in &suggestions {
            message.push_str(&format!("\n- {suggestion}\n"));
        }
        message
    };
    let id = current.save(updraft_dir, suggestion_message, rendered);

    let names: Vec<&str> = packages.keys().copied().collect();
    eprintln!(
        "warning: the following packages contain code that will be rejected by a future version of Rust: {}",
        names.join(", ")
    );
    if explicit {
        for suggestion in &suggestions {
            eprintln!("help: {suggestion}");
        }
        eprintln!(
            "note: this report can be shown with `updraft report future-incompatibilities --id {id}`"
        );
    } else {
        eprintln!(
            "note: to see what the problems were, use the option `--future-incompat-report`, or run `updraft report future-incompatibilities --id {id}`"
        );
    }
}
