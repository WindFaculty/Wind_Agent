//! DEP-001 (P11): `wind-protocol` may only depend on the kernel, the domain
//! value vocabulary and serialization tooling; never on a capability crate,
//! storage, executor or provider implementation.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-kernel",
    "wind-domain",
    "serde",
    "serde_json",
    "thiserror",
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
    "wind_agent",
    "wind_model",
    "wind_tooling",
    "wind_security",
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
fn protocol_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let doc: toml::Value = fs::read_to_string(&manifest).unwrap().parse().unwrap();
    for name in doc["dependencies"].as_table().unwrap().keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-protocol must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn protocol_source_has_no_capability_imports() {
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
        "protocol violations: {violations:#?}"
    );
}
