//! DEP-001: the composition root may compose implementations, but it must not
//! grow an infrastructure dependency of its own. Storage, providers, sandbox
//! and process mechanics stay behind `wind-adapters`/`wind-platform`.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    // Capability cores, adapters and platform services the WindRuntime wires.
    "wind-adapters",
    "wind-agent",
    "wind-capture",
    "wind-context",
    // The composition root wires the local decision service to its adapter.
    "wind-decision",
    "wind-evaluation",
    "wind-evolution",
    "wind-kernel",
    "wind-memory",
    "wind-model",
    "wind-platform",
    "wind-protocol",
    "wind-router",
    "wind-security",
    "wind-session",
    "wind-skills",
    "wind-tooling",
    "wind-workspace",
    // P03: the composition root composes the integration gate and its SDK
    // contracts (real plugin processes behind the single execution gate).
    "wind-integration-host",
    "wind-integration-sdk",
    // desktop/11-film-unreal: the Shooting surface's engine probe is the real
    // Unreal discovery, and the render dispatch target is the plugin process
    // this crate ships. Composition, not infrastructure: no OS API is touched.
    "wind-integration-unreal",
    // Composition-only utilities.
    "serde",
    "serde_json",
    "sha2",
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
