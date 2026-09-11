//! DEP-001..004: dependency direction enforcement for the CLI.
//!
//! The CLI must enter through the application facade: no direct storage,
//! provider, executor or configuration/observability implementation imports.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-app",
    "wind-contracts",
    "wind-domain",
    "clap",
    "serde",
    "serde_json",
];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "wind_config::",
    "wind_observability::",
    "rusqlite::",
    "sqlx::",
    "reqwest::",
    "tauri::",
    "hyper::",
    "wind_storage::",
    "wind_providers::",
    "wind_sandbox::",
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
fn cli_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let doc: toml::Value = text.parse().unwrap();
    let deps = doc["dependencies"].as_table().expect("[dependencies]");
    for name in deps.keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "apps/cli must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn cli_does_not_bypass_the_application_facade() {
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
        "CLI facade violations: {violations:#?}"
    );
}
