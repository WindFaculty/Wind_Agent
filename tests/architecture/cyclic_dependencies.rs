//! P01 — cyclic dependencies.
//!
//! Cycles are never allowlisted as debt: a cycle in the crate graph is a hard
//! architecture failure. The workspace check uses the same `cargo metadata`
//! checker as `ci-dependency`; the synthetic fixture proves detection still
//! works when the real workspace is clean.

use wind_architecture_tests::workspace_root;
use wind_cli::deps::{self, DepsArgs, Report, Violation, ViolationKind};

fn cycles(report: &Report) -> Vec<&Violation> {
    report
        .violations
        .iter()
        .filter(|violation| violation.kind == ViolationKind::Cycle)
        .collect()
}

#[test]
fn workspace_has_no_dependency_cycles() {
    let report = deps::check_from_options(&DepsArgs {
        json: true,
        metadata: None,
        manifest_dir: Some(workspace_root()),
        debt: None,
    })
    .expect("run cargo metadata and check cycles");
    let cycles = cycles(&report);
    assert!(
        cycles.is_empty(),
        "dependency cycles cannot be allowlisted:\n{cycles:#?}"
    );
}

#[test]
fn synthetic_cycle_is_detected() {
    let metadata = r#"{
      "packages": [
        { "name": "wind-a", "dependencies": [{ "name": "wind-b", "kind": null }] },
        { "name": "wind-b", "dependencies": [{ "name": "wind-a", "kind": null }] }
      ]
    }"#;
    let report = deps::check_metadata_json(metadata).expect("parse synthetic metadata");
    let cycles = cycles(&report);
    assert_eq!(cycles.len(), 1, "one cycle expected: {cycles:#?}");
    assert!(
        cycles[0].dependency.contains("wind-a -> wind-b -> wind-a"),
        "cycle path: {}",
        cycles[0].dependency
    );
}
