//! DOMAIN-004 / DEP-001: `wind-domain` must stay free of infrastructure.
//!
//! Two independent checks: declared dependencies in `Cargo.toml` and a source
//! scan for I/O facilities. This test is intentionally self-contained so it
//! cannot be bypassed by workspace-level tooling changes.

use std::fs;
use std::path::{Path, PathBuf};

/// `wind-kernel` is the shared, infrastructure-free primitive crate (P02);
/// it has its own purity test (`core/kernel/wind-kernel/tests/kernel_purity.rs`).
/// `wind-tooling` (P06) owns the tool domain/states and depends only on the
/// kernel, so it stays infrastructure-free as well.
const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-kernel",
    "wind-tooling",
    "serde",
    "serde_json",
    "thiserror",
    "time",
];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "std::fs",
    "std::net",
    "std::process",
    "rusqlite",
    "sqlx",
    "reqwest",
    "tauri",
    "hyper",
    "axum",
    "tokio",
    "ureq",
    "sqlite",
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
fn declared_dependencies_are_infrastructure_free() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("read Cargo.toml");
    let doc: toml::Value = text.parse().expect("parse Cargo.toml");
    let deps = doc
        .get("dependencies")
        .and_then(|v| v.as_table())
        .expect("[dependencies] table");
    for name in deps.keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-domain must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn source_does_not_use_infrastructure_apis() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    assert!(!files.is_empty(), "no source files found");
    let mut violations = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read source");
        let code: String = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        for pattern in FORBIDDEN_SOURCE_PATTERNS {
            if code.contains(pattern) {
                violations.push(format!("{} contains {:?}", file.display(), pattern));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "wind-domain infrastructure violations: {violations:#?}"
    );
}
