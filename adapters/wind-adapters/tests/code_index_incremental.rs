//! P17.6 incremental indexing acceptance. Content hashes decide invalidation:
//! touch-without-change re-parses nothing, one edit re-parses exactly one
//! file, a rename drops the stale symbol, restart reuses the stored index and
//! a corrupt index rebuilds deterministically.

use std::fs;
use std::path::Path;

use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_code_intelligence::{CodeIntelligencePort, IndexSnapshot};

const LIB: &str = "pub mod alpha;\n";
const ALPHA: &str = r#"pub struct Widget;

impl Widget {
    pub fn build(&self) -> String {
        helper()
    }
}

pub fn helper() -> String {
    "ok".to_string()
}
"#;
const FLOW: &str = r#"use fixture::alpha::Widget;

#[test]
fn widget_builds() {
    let widget = Widget;
    let built = widget.build();
    assert_eq!(built, "ok");
}
"#;
const MANIFEST: &str = r#"[package]
name = "fixture"
version = "0.1.0"
edition = "2021"
"#;

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

/// Build a fixture in a caller-provided directory (write order affects
/// discovery order, not the canonical snapshot).
fn build_fixture(root: &Path, reverse: bool) {
    let files: Vec<(&str, &str)> = vec![
        ("Cargo.toml", MANIFEST),
        ("src/lib.rs", LIB),
        ("src/alpha.rs", ALPHA),
        ("tests/flow.rs", FLOW),
    ];
    let files: Vec<(&str, &str)> = if reverse {
        files.into_iter().rev().collect()
    } else {
        files
    };
    for (path, content) in files {
        write(root, path, content);
    }
}

fn fixture() -> (tempfile::TempDir, WorkspaceIntelligence) {
    let root = tempfile::tempdir().unwrap();
    build_fixture(root.path(), false);
    let service = WorkspaceIntelligence::open(root.path()).expect("open");
    let report = service.refresh().expect("refresh");
    assert!(
        report.full_rebuild,
        "the first build of an empty store is a full build"
    );
    assert_eq!(report.parsed, 4);
    assert_eq!(report.reused, 0);
    (root, service)
}

/// Canonical projection that excludes wall-clock fingerprints.
fn digest(snapshot: &IndexSnapshot) -> Vec<String> {
    let mut lines = Vec::new();
    for file in snapshot.files() {
        lines.push(format!(
            "file:{}#{}#{}#{}",
            file.path,
            file.content_hash,
            file.parse_status.as_str(),
            file.origin.as_str()
        ));
    }
    for symbol in snapshot.symbols() {
        lines.push(format!(
            "symbol:{}#{}#{}#{}",
            symbol.symbol_id,
            symbol.signature,
            symbol.visibility.as_str(),
            symbol.line_range.start
        ));
    }
    for import in snapshot.imports() {
        lines.push(format!(
            "import:{}#{}#{:?}",
            import.path, import.target, import.resolved
        ));
    }
    for test in snapshot.tests() {
        lines.push(format!(
            "test:{}#{}#{}",
            test.path,
            test.qualified_name,
            test.kind.as_str()
        ));
    }
    for edge in snapshot.edges() {
        lines.push(format!(
            "edge:{}#{}#{}",
            edge.kind().as_str(),
            edge.from().key(),
            edge.to().key()
        ));
    }
    for documentation in snapshot.documentation() {
        lines.push(format!(
            "doc:{}#{}",
            documentation.path,
            documentation.kind.as_str()
        ));
    }
    for package in snapshot.packages() {
        lines.push(format!(
            "package:{}#{}#{:?}",
            package.manifest_path, package.name, package.dependencies
        ));
    }
    lines
}

#[test]
fn full_build_is_deterministic_across_discovery_order() {
    let first_root = tempfile::tempdir().unwrap();
    build_fixture(first_root.path(), false);
    let first = WorkspaceIntelligence::open(first_root.path()).unwrap();
    first.refresh().unwrap();

    let second_root = tempfile::tempdir().unwrap();
    build_fixture(second_root.path(), true);
    let second = WorkspaceIntelligence::open(second_root.path()).unwrap();
    second.refresh().unwrap();

    assert_eq!(
        digest(&first.index().unwrap().snapshot().clone()),
        digest(&second.index().unwrap().snapshot().clone())
    );
}

#[test]
fn touch_without_content_change_does_not_reparse() {
    let (root, service) = fixture();
    write(root.path(), "src/alpha.rs", ALPHA);

    let report = service.refresh().unwrap();
    assert_eq!(report.parsed, 0, "same content hash: zero reparse");
    assert_eq!(report.reused, 4);
    assert!(!report.full_rebuild);
}

#[test]
fn one_edit_reparses_exactly_one_file_and_reflects_dirty_source() {
    let (root, service) = fixture();
    let edited = format!("{ALPHA}\npub fn dirty_marker() {{}}\n");
    write(root.path(), "src/alpha.rs", &edited);

    let report = service.refresh().unwrap();
    assert_eq!(report.parsed, 1, "exactly the changed file is re-parsed");
    assert_eq!(report.reused, 3);

    let index = service.index().unwrap();
    assert_eq!(
        index.definition("dirty_marker").len(),
        1,
        "the dirty workspace state is what the index reflects"
    );
}

#[test]
fn symbol_rename_leaves_no_stale_symbol() {
    let (root, service) = fixture();
    write(root.path(), "src/gamma.rs", "pub fn old_name() {}\n");
    service.refresh().unwrap();
    assert_eq!(service.index().unwrap().definition("old_name").len(), 1);

    write(root.path(), "src/gamma.rs", "pub fn new_name() {}\n");
    let report = service.refresh().unwrap();
    assert_eq!(report.parsed, 1);

    let index = service.index().unwrap();
    assert!(
        index.definition("old_name").is_empty(),
        "stale symbol rate must be zero after a rename"
    );
    assert_eq!(index.definition("new_name").len(), 1);
}

#[test]
fn restart_reuses_the_persisted_index() {
    let (root, service) = fixture();
    let before = service.index().unwrap().snapshot().clone();
    drop(service);

    let reopened = WorkspaceIntelligence::open(root.path()).unwrap();
    assert_eq!(
        reopened.index().unwrap().snapshot().clone(),
        before,
        "stored raw facts rebuild the same snapshot without parsing"
    );
    let report = reopened.refresh().unwrap();
    assert_eq!(report.parsed, 0, "restart re-parses nothing");
    assert_eq!(report.reused, 4);
    assert!(!report.full_rebuild);
}

#[test]
fn corrupt_index_rebuilds_deterministically() {
    let (root, service) = fixture();
    let expected = digest(&service.index().unwrap().snapshot().clone());
    drop(service);

    fs::write(
        root.path().join(".wind/intelligence/index.db"),
        b"not a database",
    )
    .unwrap();
    let reopened = WorkspaceIntelligence::open(root.path()).unwrap();
    let report = reopened.refresh().unwrap();
    assert!(report.full_rebuild, "corruption triggers a full rebuild");
    assert_eq!(report.parsed, 4);
    assert_eq!(
        digest(&reopened.index().unwrap().snapshot().clone()),
        expected,
        "the rebuilt index is identical to the original"
    );
}

#[test]
fn index_artifacts_directory_is_local_only() {
    let (root, service) = fixture();
    fs::create_dir_all(root.path().join(".git").join("info")).unwrap();
    service.refresh().unwrap();

    let directory = root.path().join(".wind/intelligence");
    assert!(directory.join("index.db").is_file());
    assert!(directory.join("metadata.json").is_file());
    assert!(directory.join("schema-version").is_file());

    let exclude = fs::read_to_string(root.path().join(".git/info/exclude")).unwrap();
    assert_eq!(
        exclude.matches(".wind/").count(),
        1,
        "the exclude entry is added once, never duplicated"
    );
    service.refresh().unwrap();
    let exclude = fs::read_to_string(root.path().join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".wind/").count(), 1);

    let metadata = fs::read_to_string(directory.join("metadata.json")).unwrap();
    assert!(metadata.contains("\"schema_version\": 2"));
    assert!(metadata.contains("\"files\": 4"));
}

/// P9/P21: the metadata marker carries files/symbols/edges/generation, the
/// generation is monotonic and it survives a restart.
#[test]
fn metadata_reports_generation_across_refreshes() {
    use wind_adapters::intelligence::persistence::read_index_metadata;

    let bare = tempfile::tempdir().unwrap();
    build_fixture(bare.path(), false);
    assert!(
        read_index_metadata(bare.path()).is_none(),
        "a workspace without a built index has no metadata"
    );

    let (root, service) = fixture();
    let first = read_index_metadata(root.path()).expect("metadata after the fixture refresh");
    assert_eq!(first.files, 4);
    assert!(first.symbols > 0, "symbols must be counted: {first:?}");
    assert_eq!(first.generation, 1);

    service.refresh().unwrap();
    let second = read_index_metadata(root.path()).expect("metadata after the second refresh");
    assert_eq!(second.generation, 2, "the generation is monotonic");

    drop(service);
    let reopened = WorkspaceIntelligence::open(root.path()).unwrap();
    assert_eq!(
        reopened.generation(),
        2,
        "reopening continues the persisted generation"
    );
}
