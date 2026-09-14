//! DEP-001: the composition root may compose implementations, but it must not
//! grow an infrastructure dependency of its own. Storage, providers, sandbox
//! and process mechanics stay behind their adapters/platform crates.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    // Capability cores and adapters the runtime wires.
    "wind-domain",
    "wind-kernel",
    "wind-protocol",
    "wind-config",
    "wind-observability",
    "wind-storage",
    "wind-workspace",
    "wind-event-runtime",
    "wind-command-runtime",
    "wind-session",
    "wind-artifacts",
    "wind-secrets",
    "wind-model",
    "wind-providers",
    "wind-context",
    "wind-agent-runtime",
    "wind-tool-runtime",
    "wind-tooling",
    "wind-security",
    "wind-platform",
    // Composition-only utilities.
    "serde",
    "serde_json",
    "thiserror",
    "tracing",
    "toml",
];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "rusqlite::",
    "sqlx::",
    "reqwest::",
    "tauri",
    "hyper::",
    "axum::",
    "tokio::",
    "std::net",
    "windows_sys::",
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
fn runtime_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let doc: toml::Value = fs::read_to_string(&manifest).unwrap().parse().unwrap();
    for name in doc["dependencies"].as_table().unwrap().keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-runtime must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn runtime_source_has_no_infrastructure_imports() {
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
        "wind-runtime violations: {violations:#?}"
    );
}
