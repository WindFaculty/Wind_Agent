//! P20.6 Python language pack acceptance: the L1/L2 schema is unchanged while
//! a Python fixture is indexed, queried and pytest-mapped exactly like Rust.

use std::fs;
use std::path::Path;

use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_adapters::intelligence::workspace::{scan_workspace, ScannedKind};
use wind_code_intelligence::{
    CodeIntelligencePort, FactOrigin, Language, NodeRef, RelationKind, SymbolKind, TestKind,
};

const INIT: &str = "\"\"\"calc package.\"\"\"\n";

const CORE: &str = r#"class Calculator:
    def add(self, a, b):
        return a + b

def scale(value, factor):
    return value * factor

MAX_SCALE = 10
"#;

const OPS: &str = r#"from .core import scale

class Runner:
    def run(self, value):
        return scale(value, 2)
"#;

const TEST_CORE: &str = r#"from calc.core import scale

def test_scale():
    assert scale(2, 3) == 6

class TestCalculator:
    def test_add_is_not_resolved(self):
        assert scale(1, 1) == 2
"#;

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn fixture() -> (tempfile::TempDir, WorkspaceIntelligence) {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "calc/__init__.py", INIT);
    write(root.path(), "calc/core.py", CORE);
    write(root.path(), "calc/ops.py", OPS);
    write(root.path(), "tests/test_core.py", TEST_CORE);
    let service = WorkspaceIntelligence::open(root.path()).expect("open");
    let report = service.refresh().expect("refresh");
    assert_eq!(report.parsed, 4, "first build parses every scanned file");
    (root, service)
}

#[test]
fn python_files_are_parsed_not_skipped() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let snapshot = index.snapshot();
    for path in ["calc/__init__.py", "calc/core.py", "calc/ops.py"] {
        let file = snapshot.file(path).unwrap();
        assert_eq!(file.language, Some(Language::Python), "{path}");
        assert_eq!(
            file.parse_status,
            wind_code_intelligence::ParseStatus::Parsed
        );
        assert_eq!(file.origin, FactOrigin::Source);
    }
}

#[test]
fn python_symbols_and_tests_follow_the_schema() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let snapshot = index.snapshot();
    let symbols: Vec<(String, String, SymbolKind)> = snapshot
        .symbols_in_file("calc/core.py")
        .into_iter()
        .map(|symbol| {
            (
                symbol.name.clone(),
                symbol.qualified_name.clone(),
                symbol.kind,
            )
        })
        .collect();
    assert_eq!(
        symbols,
        vec![
            (
                "Calculator".to_string(),
                "Calculator".to_string(),
                SymbolKind::Struct
            ),
            (
                "add".to_string(),
                "Calculator.add".to_string(),
                SymbolKind::Function
            ),
            (
                "scale".to_string(),
                "scale".to_string(),
                SymbolKind::Function
            ),
            (
                "MAX_SCALE".to_string(),
                "MAX_SCALE".to_string(),
                SymbolKind::Const
            ),
        ]
    );

    let tests: Vec<(&str, TestKind)> = snapshot
        .tests()
        .iter()
        .map(|test| (test.qualified_name.as_str(), test.kind))
        .collect();
    assert_eq!(
        tests,
        vec![
            ("test_scale", TestKind::Integration),
            (
                "TestCalculator.test_add_is_not_resolved",
                TestKind::Integration
            ),
        ]
    );
}

#[test]
fn python_imports_resolve_relative_and_absolute() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    assert_eq!(
        index.imports("calc/ops.py"),
        vec![NodeRef::file("calc/core.py")]
    );
    assert_eq!(
        index.imports("tests/test_core.py"),
        vec![NodeRef::file("calc/core.py")]
    );
    let dependents: Vec<&str> = index
        .dependents("calc/core.py")
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(dependents, vec!["calc/ops.py", "tests/test_core.py"]);
}

#[test]
fn python_calls_and_pytest_mapping_resolve_conservatively() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let snapshot = index.snapshot();

    let scale = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "scale")
        .unwrap();
    let run = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "Runner.run")
        .unwrap();
    let test = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "test_scale")
        .unwrap();

    assert_eq!(
        index
            .callees(&run.symbol_id)
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec!["scale"]
    );
    assert_eq!(
        index
            .callers(&scale.symbol_id)
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "Runner.run",
            "test_scale",
            "TestCalculator.test_add_is_not_resolved"
        ]
    );
    assert_eq!(
        index
            .tests_for(&NodeRef::symbol(scale.symbol_id.clone()))
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec!["test_scale", "TestCalculator.test_add_is_not_resolved"],
        "every pytest function calling scale is a tested_by edge"
    );
    assert!(index
        .tests_for(&NodeRef::symbol(test.symbol_id.clone()))
        .is_empty());

    assert!(index
        .edges_of_kind(RelationKind::Defines)
        .iter()
        .any(|edge| edge.to().key() == "symbol:calc/core.py#Calculator#struct"));
}

#[test]
fn python_scan_classifies_every_indexed_file() {
    let (root, _service) = fixture();
    let files = scan_workspace(root.path()).unwrap();
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "calc/__init__.py",
            "calc/core.py",
            "calc/ops.py",
            "tests/test_core.py"
        ]
    );
    assert!(files
        .iter()
        .all(|file| matches!(file.kind, ScannedKind::Source(Language::Python))));
}
