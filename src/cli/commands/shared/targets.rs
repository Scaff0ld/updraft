use crate::cli::TargetSelectionArgs;
use crate::graph;

pub(crate) fn has_any_target_flag(t: &TargetSelectionArgs) -> bool {
    t.lib
        || !t.bin.is_empty()
        || t.bins
        || !t.example.is_empty()
        || t.examples
        || !t.test.is_empty()
        || t.tests
        || !t.bench.is_empty()
        || t.benches
        || t.all_targets
}

pub(crate) fn selection_from_build_args(
    t: &TargetSelectionArgs,
) -> (graph::TargetSelection, graph::TargetNameFilter) {
    if t.all_targets {
        return (
            graph::TargetSelection::all(),
            graph::TargetNameFilter::default(),
        );
    }
    if !has_any_target_flag(t) {
        return (
            graph::TargetSelection::default(),
            graph::TargetNameFilter::default(),
        );
    }
    (
        graph::TargetSelection {
            lib: t.lib,
            bins: t.bins,
            examples: t.examples,
            tests: t.tests,
            benches: t.benches,
        },
        graph::TargetNameFilter {
            bins: t.bin.clone(),
            examples: t.example.clone(),
            tests: t.test.clone(),
            benches: t.bench.clone(),
            ..Default::default()
        },
    )
}

pub(crate) fn selection_from_test_args(
    t: &TargetSelectionArgs,
    has_test_name: bool,
) -> (graph::TargetSelection, graph::TargetNameFilter) {
    if t.all_targets {
        return (
            graph::TargetSelection::all(),
            graph::TargetNameFilter::default(),
        );
    }
    if !has_any_target_flag(t) {
        return (
            graph::TargetSelection {
                lib: false,
                bins: false,
                examples: !has_test_name,
                tests: true,
                benches: false,
            },
            graph::TargetNameFilter {
                explicit_unit_tests: true,
                unit_test_lib: true,
                unit_test_all_bins: true,
                ..Default::default()
            },
        );
    }
    (
        graph::TargetSelection {
            lib: false,
            bins: false,
            examples: t.examples,
            tests: t.tests,
            benches: t.benches,
        },
        graph::TargetNameFilter {
            bins: Vec::new(),
            examples: t.example.clone(),
            tests: t.test.clone(),
            benches: t.bench.clone(),
            explicit_unit_tests: true,
            unit_test_lib: t.lib,
            unit_test_all_bins: t.bins,
            unit_test_bins: t.bin.clone(),
        },
    )
}

pub(crate) fn selection_from_bench_args(
    t: &TargetSelectionArgs,
) -> (graph::TargetSelection, graph::TargetNameFilter) {
    if t.all_targets {
        return (
            graph::TargetSelection::all(),
            graph::TargetNameFilter::default(),
        );
    }
    if !has_any_target_flag(t) {
        return (
            graph::TargetSelection {
                lib: false,
                bins: false,
                examples: false,
                tests: false,
                benches: true,
            },
            graph::TargetNameFilter::default(),
        );
    }
    selection_from_build_args(t)
}
