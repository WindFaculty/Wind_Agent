//! P17 L1/L2 acceptance: a fixture Rust workspace is indexed and queried.
//! Symbol precision is measured against an explicit expected table.

use std::fs;
use std::path::Path;

use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_adapters::intelligence::workspace::{scan_workspace, ScannedKind};
use wind_code_intelligence::{
    CodeIntelligencePort, DocumentationKind, FactOrigin, NodeRef, RelationKind, SymbolKind,
    Visibility,
};

const ALPHA: &str = r#"//! Alpha module.

pub struct Widget {
    pub name: String,
}

impl Widget {
    pub fn build(&self) -> String {
        helper(&self.name)
    }
}

trait Build {
    fn build(&self) -> String;
}

pub fn helper(name: &str) -> String {
    format!("{name}!")
}

pub const LIMIT: usize = 3;

mod hidden {
    pub fn nested() {}
}

pub struct Gadget;

impl Build for Gadget {}
"#;

const BETA: &str = r#"use crate::alpha::Widget;

pub fn make() -> Widget {
    Widget {
        name: String::new(),
    }
}
"#;

const LIB: &str = "pub mod alpha;\npub mod beta;\n";

const FLOW: &str = r#"use fixture::alpha::helper;

#[test]
fn helper_works() {
    let greeting = helper("x");
    assert_eq!(greeting, "x!");
}
"#;

const MANIFEST: &str = r#"[package]
name = "fixture"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = "1"
"#;

const README: &str = r#"# fixture

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| Widget | `src/alpha.rs` |
| Flows | `tests/flow.rs` |
"#;

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// Build the fixture workspace and return an opened, refreshed service.
fn fixture() -> (tempfile::TempDir, WorkspaceIntelligence) {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "Cargo.toml", MANIFEST);
    write(root.path(), "README.md", README);
    write(root.path(), "src/lib.rs", LIB);
    write(root.path(), "src/alpha.rs", ALPHA);
    write(root.path(), "src/beta.rs", BETA);
    write(root.path(), "tests/flow.rs", FLOW);
    let service = WorkspaceIntelligence::open(root.path()).expect("open");
    let report = service.refresh().expect("refresh");
    assert_eq!(report.parsed, 6, "first build parses every scanned file");
    (root, service)
}

#[test]
fn rust_symbol_precision_meets_the_acceptance_corpus() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let parsed: Vec<(String, String, SymbolKind, Visibility)> = index
        .snapshot()
        .symbols_in_file("src/alpha.rs")
        .into_iter()
        .map(|symbol| {
            (
                symbol.name.clone(),
                symbol.qualified_name.clone(),
                symbol.kind,
                symbol.visibility,
            )
        })
        .collect();

    let expected: Vec<(&str, &str, SymbolKind, Visibility)> = vec![
        ("Widget", "Widget", SymbolKind::Struct, Visibility::Public),
        ("Widget", "Widget", SymbolKind::Impl, Visibility::Private),
        (
            "build",
            "Widget::build",
            SymbolKind::Function,
            Visibility::Public,
        ),
        ("Build", "Build", SymbolKind::Trait, Visibility::Private),
        (
            "build",
            "Build::build",
            SymbolKind::Function,
            Visibility::Private,
        ),
        ("helper", "helper", SymbolKind::Function, Visibility::Public),
        ("LIMIT", "LIMIT", SymbolKind::Const, Visibility::Public),
        ("hidden", "hidden", SymbolKind::Module, Visibility::Private),
        (
            "nested",
            "hidden::nested",
            SymbolKind::Function,
            Visibility::Public,
        ),
        ("Gadget", "Gadget", SymbolKind::Struct, Visibility::Public),
        ("Gadget", "Gadget", SymbolKind::Impl, Visibility::Private),
    ];
    assert_eq!(
        parsed.len(),
        expected.len(),
        "symbol count must match the corpus exactly: {parsed:#?}"
    );
    for (found, wanted) in parsed.iter().zip(expected.iter()) {
        assert_eq!(
            (found.0.as_str(), found.1.as_str(), found.2, found.3),
            *wanted,
            "symbol mismatch"
        );
    }

    let widget = index
        .snapshot()
        .symbols_in_file("src/alpha.rs")
        .into_iter()
        .find(|symbol| symbol.kind == SymbolKind::Struct)
        .unwrap();
    assert!(widget.signature.starts_with("pub struct Widget"));
    assert!(index
        .snapshot()
        .symbols_in_file("src/alpha.rs")
        .iter()
        .all(|symbol| symbol.origin == FactOrigin::Source));
}

#[test]
fn definition_lookup_is_exact_on_the_acceptance_corpus() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();

    let cases = [
        ("Widget", "src/alpha.rs", SymbolKind::Struct),
        ("Widget::build", "src/alpha.rs", SymbolKind::Function),
        ("helper", "src/alpha.rs", SymbolKind::Function),
        ("make", "src/beta.rs", SymbolKind::Function),
        ("helper_works", "tests/flow.rs", SymbolKind::Function),
        ("Build", "src/alpha.rs", SymbolKind::Trait),
    ];
    for (query, path, kind) in cases {
        let results = index.definition(query);
        assert!(
            !results.is_empty(),
            "definition({query}) must resolve on the corpus"
        );
        assert_eq!(
            (results[0].path.as_str(), results[0].kind),
            (path, kind),
            "definition({query}) ranked the wrong first result"
        );
    }
}

#[test]
fn relation_queries_resolve_conservatively() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let snapshot = index.snapshot();

    let helper = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "helper")
        .unwrap();
    let build = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "Widget::build")
        .unwrap();
    let test = snapshot
        .symbols()
        .iter()
        .find(|symbol| symbol.qualified_name == "helper_works")
        .unwrap();

    assert_eq!(
        index
            .callees(&build.symbol_id)
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec!["helper"]
    );
    assert_eq!(
        index
            .callers(&helper.symbol_id)
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec!["Widget::build", "helper_works"],
        "both the production call and the test call are resolved callers"
    );
    assert_eq!(
        index
            .tests_for(&NodeRef::symbol(helper.symbol_id.clone()))
            .iter()
            .map(|symbol| symbol.qualified_name.as_str())
            .collect::<Vec<_>>(),
        vec!["helper_works"],
        "the integration test calls helper, so helper is tested_by it"
    );
    assert!(index
        .tests_for(&NodeRef::symbol(test.symbol_id.clone()))
        .is_empty());

    assert_eq!(
        index.imports("src/beta.rs"),
        vec![NodeRef::file("src/alpha.rs")]
    );
    let dependents: Vec<&str> = index
        .dependents("src/alpha.rs")
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(dependents, vec!["src/beta.rs", "tests/flow.rs"]);

    let implements = index.edges_of_kind(RelationKind::Implements);
    assert!(
        implements
            .iter()
            .any(|edge| edge.to().key().contains("Build")),
        "impl Build for Gadget must produce an implements edge"
    );

    let lib = NodeRef::file("src/lib.rs");
    let path = index
        .dependency_path(&lib, &NodeRef::file("src/alpha.rs"), 3)
        .expect("module declaration contains the file");
    assert_eq!(
        path,
        vec![lib.clone(), NodeRef::file("src/alpha.rs")],
        "dependency_path follows the module layout"
    );

    let neighbors = index.neighbors(&NodeRef::symbol(build.symbol_id.clone()), 1);
    assert!(neighbors
        .iter()
        .any(|neighbor| neighbor.node.key().contains("#helper#")
            && neighbor.via == RelationKind::Calls));
}

#[test]
fn documentation_and_config_facts_have_lower_authority() {
    let (_root, service) = fixture();
    let index = service.index().unwrap();
    let snapshot = index.snapshot();

    let docs = snapshot.file("README.md").unwrap();
    assert_eq!(docs.origin, FactOrigin::Documentation);
    assert_eq!(
        docs.parse_status,
        wind_code_intelligence::ParseStatus::Parsed
    );
    let record = snapshot.documentation().first().unwrap();
    assert_eq!(record.kind, DocumentationKind::Readme);
    assert_eq!(record.headings, vec!["fixture", "IF YOU NEED TO CHANGE"]);
    assert_eq!(
        record.routing_targets,
        vec!["src/alpha.rs", "tests/flow.rs"]
    );

    let manifest = snapshot.file("Cargo.toml").unwrap();
    assert_eq!(manifest.origin, FactOrigin::Config);
    let package = snapshot.packages().first().unwrap();
    assert_eq!(package.name, "fixture");
    assert_eq!(package.dependencies, vec!["serde"]);
    assert!(index
        .edges_of_kind(RelationKind::DependsOn)
        .iter()
        .any(|edge| edge.to().key() == "external:serde"));

    assert!(FactOrigin::Documentation.rank() < FactOrigin::Source.rank());
}

#[test]
fn workspace_scan_classifies_every_indexed_file() {
    let (root, _service) = fixture();
    let files = scan_workspace(root.path()).unwrap();
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "Cargo.toml",
            "README.md",
            "src/alpha.rs",
            "src/beta.rs",
            "src/lib.rs",
            "tests/flow.rs"
        ]
    );
    let hashes: Vec<&str> = files
        .iter()
        .map(|file| file.content_hash.as_str())
        .collect();
    assert!(hashes.iter().all(|hash| hash.len() == 64), "sha-256 hex");
    assert!(matches!(files[0].kind, ScannedKind::Config(_)));
    assert!(matches!(files[1].kind, ScannedKind::Documentation(_)));
    assert!(matches!(files[2].kind, ScannedKind::Source(_)));
}
