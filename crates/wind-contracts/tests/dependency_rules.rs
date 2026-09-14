//! DEP-001 (P11): `wind-contracts` is a compatibility bridge. It may only
//! depend on the owner crates whose items it re-exports plus serialization
//! tooling; never on storage, executor or provider implementations.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-kernel",
    "wind-protocol",
    "wind-model",
    "wind-tooling",
    "wind-security",
    "wind-agent",
    "serde_json",
];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "rusqlite",
    "sqlx",
    "reqwest",
    "tauri",
    "hyper",
    "axum",
    "tokio",
    "wind_storage",
    "wind_providers",
];

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn contracts_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let doc: toml::Value = fs::read_to_string(&manifest).unwrap().parse().unwrap();
    for name in doc["dependencies"].as_table().unwrap().keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-contracts must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn contracts_source_has_no_infrastructure_imports() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut violations = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let code: String = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        for pattern in FORBIDDEN_SOURCE_PATTERNS {
            if code.contains(pattern) {
                violations.push(format!("{} contains {pattern:?}", file.display()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "contracts violations: {violations:#?}"
    );
}

#[test]
fn bridge_has_no_glob_reexports() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut violations = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for (index, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("pub use ") && code.contains("::*") {
                violations.push(format!("{}:{}", file.display(), index + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "glob re-exports are forbidden in the bridge: {violations:#?}"
    );
}
