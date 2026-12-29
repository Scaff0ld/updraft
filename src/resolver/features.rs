//! Utilities for the index feature syntax.

use std::collections::BTreeMap;

/// `"foo/bar"` o `"foo?/bar"` -> (`foo`, `bar`).
pub(crate) fn split_feature(value: &str) -> Option<(String, String)> {
    let (dependency, feature) = value.split_once('/')?;
    Some((
        dependency.trim_end_matches('?').to_owned(),
        feature.to_owned(),
    ))
}

/// A `dep:name` in any feature suppresses the implicit `name` feature.
pub(crate) fn uses_dep_syntax(features: &BTreeMap<String, Vec<String>>, name: &str) -> bool {
    let needle = format!("dep:{name}");
    features
        .values()
        .any(|values| values.iter().any(|value| value == &needle))
}
