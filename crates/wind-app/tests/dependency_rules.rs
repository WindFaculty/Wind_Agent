//! DEP-001: the composition root may compose implementations. G04 adds the
//! tool pipeline, policy, approval and sandbox composition; the executor,
//! policy and approval services still only meet here.

use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &[
    "wind-domain",
    // P11: wire protocol envelopes and kernel primitives (agent no longer
    // reaches contracts through the composition root).
    "wind-protocol",
    "wind-kernel",
    "wind-config",
    "wind-observability",
    "wind-storage",
    "wind-workspace",
    "wind-event-runtime",
    "wind-command-runtime",
    // P07: session capability core (lifecycle + recovery + history).
    "wind-session",
    "wind-artifacts",
    "wind-secrets",
    // P05: model capability core (catalog + gateway + protocol).
    "wind-model",
    "wind-providers",
    // P08: context capability core (instruction + history + budget).
    "wind-context",
    "wind-agent-runtime",
    // G04 composition (one execution pipeline).
    "wind-tool-runtime",
    "wind-tooling",
    // P09: security capability core (policy + approval + sandbox semantics)
    // and the platform probes it is wired with.
    "wind-security",
    "wind-platform",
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
