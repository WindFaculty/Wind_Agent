//! DEP-001: `wind-contracts` may only depend on the domain, the model
//! capability it bridges (P05) and protocol tooling; never on storage,
//! executor or provider implementations.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-kernel",
    "wind-domain",
    // P05: `wind-contracts::{model,dto}` are compatibility re-exports of
    // `wind-model`; there is no reverse edge.
    "wind-model",
    "serde",
    "serde_json",
    "thiserror",
    "tempfile",
    // G04-01: canonical argument hashing needs a digest without dragging in
    // storage/executor infrastructure.
    "sha2",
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
