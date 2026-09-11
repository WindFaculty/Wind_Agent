//! DEP-001: the composition root may compose implementations, but at G01 it
//! must not grow infrastructure dependencies beyond the foundation layer.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-domain",
    "wind-contracts",
    "wind-config",
    "wind-observability",
    "wind-storage",
    "wind-workspace",
    "wind-event-runtime",
    "wind-command-runtime",
    "wind-session-runtime",
    "wind-artifacts",
    "wind-secrets",
    "wind-model-catalog",
    "wind-providers",
    "wind-context-core",
    "wind-instruction-runtime",
    "wind-model-gateway",
    "wind-agent-runtime",
    "serde",
    "serde_json",
    "thiserror",
    "tracing",
];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "rusqlite::",
    "sqlx::",
    "reqwest::",
    "tauri",
    "hyper::",
    "axum::",
    "tokio::",
    "wind_sandbox::",
    "std::net",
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
fn app_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let doc: toml::Value = fs::read_to_string(&manifest).unwrap().parse().unwrap();
    for name in doc["dependencies"].as_table().unwrap().keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-app must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn app_source_has_no_infrastructure_imports() {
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
        "wind-app violations: {violations:#?}"
    );
}
