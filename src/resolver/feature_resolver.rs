//! Cargo's second-pass feature resolver (the `resolver = "2"`/`"3"` semantics).
//!
//! The dependency resolver activates a union of every feature any requester
//! could enable. This pass narrows that union per `(package, namespace)`:
//! host/build dependencies get their own feature namespace, dev-dependencies
//! are skipped when no dev unit is built, and target-specific dependencies
//! that are not active for the platform do not contribute features.
//!
//! It only ever removes features, so it is safe to apply on top of the
//! resolver's result.

use std::collections::{BTreeMap, BTreeSet};

use crate::platform::{Platform, eval_cfg};

use super::types::{
    FeaturesFor, PackageId, Resolve, ResolvedEdge, ResolvedFeatureSet, ResolvedFeatures,
};

/// Inputs of the feature pass.
pub struct FeatureOptions<'a> {
    pub resolver: u8,
    pub has_dev_units: bool,
    pub forced_features: BTreeSet<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub platform: &'a Platform,
    pub proc_macros: &'a BTreeSet<PackageId>,
}

/// Owned version of [`FeatureOptions`], kept by callers that run the pass later.
#[derive(Debug, Clone)]
pub struct FeatureRequest {
    pub resolver: u8,
    pub has_dev_units: bool,
    pub forced_features: BTreeSet<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub platform: Platform,
}

#[derive(Debug, Clone)]
enum FeatureValue {
    Feature(String),
    Dep {
        name: String,
    },
    DepFeature {
        dep: String,
        feature: String,
        weak: bool,
    },
}

impl FeatureValue {
    fn parse(value: &str) -> Self {
        if let Some(name) = value.strip_prefix("dep:") {
            return FeatureValue::Dep {
                name: name.to_owned(),
            };
        }
        if let Some((dep, feature)) = value.split_once('/') {
            let weak = dep.ends_with('?');
            return FeatureValue::DepFeature {
                dep: dep.trim_end_matches('?').to_owned(),
                feature: feature.to_owned(),
                weak,
            };
        }
        FeatureValue::Feature(value.to_owned())
    }
}

type Key = (PackageId, FeaturesFor);

struct FeatureResolver<'a> {
    resolve: &'a Resolve,
    platform: &'a Platform,
    forced: BTreeSet<String>,
    all_features: bool,
    no_default_features: bool,
    decouple_host_deps: bool,
    decouple_dev_deps: bool,
    ignore_inactive_targets: bool,
    proc_macros: &'a BTreeSet<PackageId>,
    activated_features: BTreeMap<Key, BTreeSet<String>>,
    activated_dependencies: BTreeMap<Key, BTreeSet<String>>,
    processed_deps: BTreeSet<Key>,
    deferred_weak_dependencies: BTreeMap<(PackageId, FeaturesFor, String), BTreeSet<String>>,
}

/// Runs the feature pass over an already resolved graph, starting from the
/// packages the build actually selected.
pub fn resolve_features(
    resolve: &Resolve,
    roots: &[PackageId],
    options: &FeatureOptions<'_>,
) -> ResolvedFeatures {
    let mut resolver = FeatureResolver {
        resolve,
        platform: options.platform,
        forced: options.forced_features.clone(),
        all_features: options.all_features,
        no_default_features: options.no_default_features,
        decouple_host_deps: options.resolver >= 2,
        decouple_dev_deps: options.resolver >= 2 && !options.has_dev_units,
        ignore_inactive_targets: options.resolver >= 2,
        proc_macros: options.proc_macros,
        activated_features: BTreeMap::new(),
        activated_dependencies: BTreeMap::new(),
        processed_deps: BTreeSet::new(),
        deferred_weak_dependencies: BTreeMap::new(),
    };
    resolver.run(roots);
    resolver.finish()
}

impl FeatureResolver<'_> {
    fn run(&mut self, roots: &[PackageId]) {
        let mut seen = BTreeSet::new();
        for root in roots {
            if !seen.insert(root.clone()) {
                continue;
            }
            let values = self.requested_values(root);
            if self.proc_macros.contains(root) {
                // Cargo also activates the target namespace: a proc-macro can
                // have other targets (bins, tests) or be selected directly.
                self.activate_package(root, FeaturesFor::NormalOrDev, &values);
                self.activate_package(root, FeaturesFor::HostDep, &values);
            } else {
                self.activate_package(root, FeaturesFor::NormalOrDev, &values);
            }
        }
    }

    fn feature_map(&self, package: &PackageId) -> &BTreeMap<String, Vec<String>> {
        self.resolve
            .nodes
            .get(package)
            .map(|node| &node.feature_map)
            .unwrap_or(&EMPTY_FEATURES)
    }

    fn requested_values(&self, package: &PackageId) -> Vec<FeatureValue> {
        let map = self.feature_map(package);
        let mut values: Vec<FeatureValue> = self
            .forced
            .iter()
            .cloned()
            .map(FeatureValue::Feature)
            .collect();
        if !self.no_default_features && map.contains_key("default") {
            values.push(FeatureValue::Feature("default".into()));
        }
        if self.all_features {
            values.extend(map.keys().cloned().map(FeatureValue::Feature));
        }
        values
    }

    fn dependency_values(&self, dependency: &PackageId, edge: &ResolvedEdge) -> Vec<FeatureValue> {
        let map = self.feature_map(dependency);
        let mut values: Vec<FeatureValue> = edge
            .features
            .iter()
            .cloned()
            .map(FeatureValue::Feature)
            .collect();
        if edge.default_features && map.contains_key("default") {
            values.push(FeatureValue::Feature("default".into()));
        }
        values
    }

    /// Dependencies of `package` in namespace `namespace`, with the namespace
    /// each dependency is resolved under.
    fn dependencies(
        &self,
        package: &PackageId,
        namespace: FeaturesFor,
    ) -> Vec<(String, PackageId, ResolvedEdge, FeaturesFor)> {
        let Some(node) = self.resolve.nodes.get(package) else {
            return Vec::new();
        };
        node.dependencies
            .iter()
            .filter(|(_, edge)| {
                if self.ignore_inactive_targets
                    && let Some(target) = &edge.target
                    && !eval_cfg(target, self.platform)
                {
                    return false;
                }
                !(self.decouple_dev_deps && edge.kind == "dev")
            })
            .map(|(alias, edge)| {
                let dependency_namespace = if namespace != FeaturesFor::HostDep
                    && self.decouple_host_deps
                    && (edge.kind == "build" || self.proc_macros.contains(&edge.package))
                {
                    FeaturesFor::HostDep
                } else {
                    namespace
                };
                (
                    alias.clone(),
                    edge.package.clone(),
                    edge.clone(),
                    dependency_namespace,
                )
            })
            .collect()
    }

    fn activate_package(
        &mut self,
        package: &PackageId,
        namespace: FeaturesFor,
        values: &[FeatureValue],
    ) {
        self.activated_features
            .entry((package.clone(), namespace))
            .or_default();
        for value in values {
            self.activate_value(package, namespace, value);
        }
        if !self.processed_deps.insert((package.clone(), namespace)) {
            return;
        }
        for (_, dependency, edge, dependency_namespace) in self.dependencies(package, namespace) {
            if edge.optional {
                // Optional dependencies are enabled from `activate_value`.
                continue;
            }
            let values = self.dependency_values(&dependency, &edge);
            self.activate_package(&dependency, dependency_namespace, &values);
        }
    }

    fn activate_value(
        &mut self,
        package: &PackageId,
        namespace: FeaturesFor,
        value: &FeatureValue,
    ) {
        match value {
            FeatureValue::Feature(name) => self.activate_feature(package, namespace, name),
            FeatureValue::Dep { name } => self.activate_dependency(package, namespace, name),
            FeatureValue::DepFeature { dep, feature, weak } => {
                self.activate_dep_feature(package, namespace, dep, feature, *weak)
            }
        }
    }

    fn activate_feature(&mut self, package: &PackageId, namespace: FeaturesFor, name: &str) {
        let enabled = self
            .activated_features
            .entry((package.clone(), namespace))
            .or_default();
        if !enabled.insert(name.to_owned()) {
            return;
        }
        match self.feature_map(package).get(name).cloned() {
            Some(values) => {
                for value in values {
                    self.activate_value(package, namespace, &FeatureValue::parse(&value));
                }
            }
            // Optional dependencies imply a feature with their own name,
            // unless `dep:name` hides it.
            None => {
                let implicit = !super::features::uses_dep_syntax(self.feature_map(package), name)
                    && self
                        .dependencies(package, namespace)
                        .into_iter()
                        .any(|(alias, _, edge, _)| alias == name && edge.optional);
                if implicit {
                    self.activate_dependency(package, namespace, name);
                }
            }
        }
    }

    fn activate_dependency(&mut self, package: &PackageId, namespace: FeaturesFor, name: &str) {
        self.activated_dependencies
            .entry((package.clone(), namespace))
            .or_default()
            .insert(name.to_owned());
        let deferred =
            self.deferred_weak_dependencies
                .remove(&(package.clone(), namespace, name.to_owned()));
        for (alias, dependency, edge, dependency_namespace) in self.dependencies(package, namespace)
        {
            if alias != name {
                continue;
            }
            if let Some(features) = &deferred {
                for feature in features {
                    self.activate_value(
                        &dependency,
                        dependency_namespace,
                        &FeatureValue::Feature(feature.clone()),
                    );
                }
            }
            let values = self.dependency_values(&dependency, &edge);
            self.activate_package(&dependency, dependency_namespace, &values);
        }
    }

    fn activate_dep_feature(
        &mut self,
        package: &PackageId,
        namespace: FeaturesFor,
        dep_name: &str,
        dep_feature: &str,
        weak: bool,
    ) {
        for (alias, dependency, edge, dependency_namespace) in self.dependencies(package, namespace)
        {
            if alias != dep_name {
                continue;
            }
            if edge.optional {
                if weak
                    && !self
                        .activated_dependencies
                        .get(&(package.clone(), namespace))
                        .map(|deps| deps.contains(dep_name))
                        .unwrap_or(false)
                {
                    self.deferred_weak_dependencies
                        .entry((package.clone(), namespace, dep_name.to_owned()))
                        .or_default()
                        .insert(dep_feature.to_owned());
                    continue;
                }
                self.activate_value(
                    package,
                    namespace,
                    &FeatureValue::Dep {
                        name: dep_name.to_owned(),
                    },
                );
                if !weak && self.feature_map(package).contains_key(dep_name) {
                    self.activate_feature(package, namespace, dep_name);
                }
            }
            self.activate_value(
                &dependency,
                dependency_namespace,
                &FeatureValue::Feature(dep_feature.to_owned()),
            );
        }
    }

    fn finish(self) -> ResolvedFeatures {
        let mut result = ResolvedFeatures::default();
        let mut keys: BTreeSet<Key> = self.activated_features.keys().cloned().collect();
        keys.extend(self.activated_dependencies.keys().cloned());
        for key in keys {
            result.insert(ResolvedFeatureSet {
                package: key.0.clone(),
                features_for: key.1,
                features: self
                    .activated_features
                    .get(&key)
                    .cloned()
                    .unwrap_or_default(),
                dependencies: self
                    .activated_dependencies
                    .get(&key)
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        result
    }
}

static EMPTY_FEATURES: BTreeMap<String, Vec<String>> = BTreeMap::new();
