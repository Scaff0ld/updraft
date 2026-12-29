use std::collections::BTreeMap;

use anyhow::{Result, anyhow};

use super::{IndexProvider, IndexVersion};

pub struct FixtureIndex {
    entries: BTreeMap<String, Vec<IndexVersion>>,
}

impl FixtureIndex {
    pub fn new(entries: Vec<IndexVersion>) -> Self {
        let mut map: BTreeMap<String, Vec<IndexVersion>> = BTreeMap::new();
        for entry in entries {
            map.entry(entry.name.clone()).or_default().push(entry);
        }
        Self { entries: map }
    }
}

impl IndexProvider for FixtureIndex {
    fn versions(&self, name: &str) -> Result<Vec<IndexVersion>> {
        self.entries
            .get(&name.to_ascii_lowercase())
            .cloned()
            .ok_or_else(|| anyhow!("unknown crate in fixture: `{name}`"))
    }
}
