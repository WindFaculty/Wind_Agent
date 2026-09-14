//! P20.4 acceptance: the targeted verification planner maps changed files to
//! the tests that cover them (tested_by edges), falls back to the path/name
//! heuristic and finally to a language checker. Targeted test recall is
//! measured against an explicit expected table (>= 90%).

use std::fs;
use std::path::Path;
use std::sync::Arc;

use wind_adapters::agent::verification_targets::IntelligenceVerificationTargets;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_agent::{VerificationTarget, VerificationTargetPort};

const WORKSPACE_MANIFEST: &str = r#"[workspace]
members = ["calc"]
resolver = "2"
"#;

const CALC_MANIFEST: &str = r#"[package]
name = "calc"
version = "0.1.0"
edition = "2021"
"#;

const CALC_LIB: &str = r#"pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn add_works() {
        let sum = add(2, 2);
        assert_eq!(sum, 4);
    }
}
"#;

const CALC_UTIL: &str = r#"pub fn scale(value: i32) -> i32 {
    value * 2
}
"#;

const CALC_UTIL_TEST: &str = r#"#[test]
fn util_smoke() {
    assert!(true);
}
"#;

const CALC_EMPTY: &str = r#"pub fn untouched(value: i32) -> i32 {
    value
}
"#;

const PKG_INIT: &str = "\"\"\"pkg.\"\"\"\n";

const PKG_CORE: &str = r#"def combine(a, b):
    return a + b
"#;

const PKG_TEST: &str = r#"from pkg.core import combine

def test_combine():
    assert combine(2, 2) == 4
"#;

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn planner() -> (tempfile::TempDir, IntelligenceVerificationTargets) {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "Cargo.toml", WORKSPACE_MANIFEST);
    write(root.path(), "calc/Cargo.toml", CALC_MANIFEST);
    write(root.path(), "calc/src/lib.rs", CALC_LIB);
    write(root.path(), "calc/src/util.rs", CALC_UTIL);
    write(root.path(), "calc/src/empty.rs", CALC_EMPTY);
    write(root.path(), "calc/tests/util.rs", CALC_UTIL_TEST);
    write(root.path(), "pkg/__init__.py", PKG_INIT);
    write(root.path(), "pkg/core.py", PKG_CORE);
    write(root.path(), "tests/test_core.py", PKG_TEST);
    let intelligence = Arc::new(WorkspaceIntelligence::open(root.path()).expect("open"));
    intelligence.refresh().expect("refresh");
    let planner = IntelligenceVerificationTargets::new(intelligence);
    (root, planner)
}

fn args_of(target: &VerificationTarget) -> Vec<String> {
    target
        .criterion
        .params
        .get("args")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn executable_of(target: &VerificationTarget) -> String {
    target
        .criterion
        .params
        .get("executable")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The gate: every expected test mapping is found (recall >= 90%; the fixture
/// maps 100%).
#[test]
fn targeted_test_recall_meets_the_acceptance_gate() {
    let (_root, planner) = planner();
    let expected = [
        ("calc/src/lib.rs", "tests::add_works"),
        ("tests/test_core.py", "test_combine"),
    ];
    let mut found = 0usize;
    for (changed, test_name) in expected {
        let targets = planner.targets_for_changed(&[changed.to_string()]);
        let matched = targets.iter().any(|target| {
            target.criterion.params.get("args").is_some_and(|args| {
                args.as_array().is_some_and(|items| {
                    items.iter().any(|item| item.as_str() == Some(test_name))
                        || items
                            .iter()
                            .any(|item| item.as_str().is_some_and(|arg| arg.contains(test_name)))
                })
            })
        });
        assert!(
            matched,
            "no targeted command covering {test_name} for {changed}: {targets:?}"
        );
        found += 1;
    }
    let recall = found as f64 / expected.len() as f64;
    assert!(
        recall >= 0.90,
        "targeted test recall {recall:.2} below gate"
    );
}

#[test]
fn tested_by_edges_produce_cargo_and_pytest_commands() {
    let (_root, planner) = planner();

    let rust = planner.targets_for_changed(&["calc/src/lib.rs".to_string()]);
    let target = rust
        .iter()
        .find(|target| args_of(target).contains(&"tests::add_works".to_string()))
        .expect("rust test target");
    assert_eq!(executable_of(target), "cargo");
    assert_eq!(
        &args_of(target)[..2],
        ["test".to_string(), "-p".to_string()]
    );
    assert_eq!(args_of(target)[2], "calc");
    assert_eq!(target.reason, "tested_by edge");

    let python = planner.targets_for_changed(&["pkg/core.py".to_string()]);
    let target = python
        .iter()
        .find(|target| {
            args_of(target)
                .iter()
                .any(|arg| arg.contains("tests/test_core.py::test_combine"))
        })
        .expect("python test target");
    assert_eq!(executable_of(target), "python");
    assert_eq!(&args_of(target)[..3], ["-m", "pytest", "-q"]);
    assert_eq!(target.reason, "tested_by edge");
}

#[test]
fn path_heuristic_and_language_fallback_cover_unmapped_files() {
    let (_root, planner) = planner();

    let heuristic = planner.targets_for_changed(&["calc/src/util.rs".to_string()]);
    let target = heuristic
        .iter()
        .find(|target| target.reason == "path heuristic")
        .expect("path heuristic target");
    assert!(
        args_of(target).iter().any(|arg| arg == "util_smoke"),
        "heuristic must point at the mirror test: {target:?}"
    );

    let fallback = planner.targets_for_changed(&["calc/src/empty.rs".to_string()]);
    let target = fallback
        .iter()
        .find(|target| target.reason.contains("language checker"))
        .expect("language checker fallback");
    assert_eq!(executable_of(target), "cargo");
    assert_eq!(args_of(target), ["check", "-p", "calc"]);
}

#[test]
fn planning_is_deterministic() {
    let (_root, planner) = planner();
    let changed = vec![
        "calc/src/lib.rs".to_string(),
        "pkg/core.py".to_string(),
        "calc/src/empty.rs".to_string(),
    ];
    let first = planner.targets_for_changed(&changed);
    let second = planner.targets_for_changed(&changed);
    assert_eq!(first, second, "same changed set -> same plan");
    assert!(!first.is_empty());
}
