//! P02 — kernel purity.
//!
//! The kernel is the shared runtime vocabulary and must stay tiny and
//! business-free. This suite freezes:
//!
//! 1. declared dependencies: only infrastructure-free crates;
//! 2. the public surface: modules and type/const declarations are allowlisted,
//!    so a new public item requires a deliberate review of this file;
//! 3. source vocabulary: no infrastructure APIs and no business concepts
//!    (TurnState, SessionState, Model/Tool/Provider/Approval/Workspace types).
//!
//! The workspace dependency policy (`wind-cli deps check`) plus
//! `tests/architecture/*` enforce the same gate across the repository.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const ALLOWED_DEPENDENCIES: &[&str] = &["serde", "serde_json", "thiserror", "time"];
const ALLOWED_DEV_DEPENDENCIES: &[&str] = &["toml"];

const ALLOWED_MODULES: &[&str] = &["cancellation", "error", "event", "identity", "time"];

/// Reviewed public surface at P02. `define_id!` generates the ID newtypes from
/// a macro body, so they are not part of this lexical scan; `identity.rs` tests
/// plus `ID_SPECS` keep them honest.
const ALLOWED_PUBLIC_ITEMS: &[&str] = &[
    // identity
    "MAX_ID_LEN",
    "IdError",
    "IdKind",
    "IdSource",
    "ID_SPECS",
    // error
    "MAX_MESSAGE_SAFE_LEN",
    "ErrorCategory",
    "ErrorCode",
    "InternalErrorKind",
    "DomainError",
    "RuntimeError",
    "Result",
    // time
    "Timestamp",
    "Clock",
    "SystemClock",
    // cancellation
    "CancelToken",
    "CancellationToken",
    "CancellationReason",
    // event
    "EventMetadata",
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
    "windows_sys",
];

/// Business concepts that must never enter the kernel (P02 spec).
const FORBIDDEN_BUSINESS_TYPES: &[&str] = &[
    "TurnState",
    "SessionState",
    "AgentStrategy",
    "ApprovalState",
    "ModelRequestState",
    "ToolOperationState",
    "ToolAttemptState",
    "TurnPhase",
    "VerificationState",
    "WorkspaceService",
    "SandboxProfile",
    "ModelRequest",
    "ModelResponse",
    "ModelGateway",
    "ToolExecutor",
    "ToolResult",
    "CanonicalToolCall",
    "EventEnvelope",
    "PolicyDecision",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn src_files() -> Vec<PathBuf> {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(&manifest_dir().join("src"), &mut files);
    files.sort();
    assert!(!files.is_empty(), "no kernel sources found");
    files
}

fn strip_comments(text: &str) -> String {
    text.lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

fn brace_delta(line: &str) -> i32 {
    line.chars().filter(|c| *c == '{').count() as i32
        - line.chars().filter(|c| *c == '}').count() as i32
}

/// Column-0 `pub mod` / `pub struct|enum|trait|type|const` declarations,
/// skipping `macro_rules!` bodies (their generated items are reviewed in the
/// macro definition itself).
fn declared_surface() -> (BTreeSet<String>, BTreeSet<String>) {
    let mut items = BTreeSet::new();
    let mut modules = BTreeSet::new();
    for file in src_files() {
        let text = fs::read_to_string(&file).expect("read kernel source");
        let code = strip_comments(&text);
        let mut macro_depth = 0;
        for line in code.lines() {
            if macro_depth == 0 && line.starts_with("macro_rules!") {
                macro_depth += brace_delta(line);
                continue;
            }
            if macro_depth > 0 {
                macro_depth += brace_delta(line);
                continue;
            }
            if let Some(rest) = line.strip_prefix("pub mod ") {
                modules.insert(rest.trim_end_matches(';').trim().to_string());
                continue;
            }
            for keyword in [
                "pub struct ",
                "pub enum ",
                "pub trait ",
                "pub type ",
                "pub const ",
            ] {
                if let Some(rest) = line.strip_prefix(keyword) {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() {
                        items.insert(name);
                    }
                    break;
                }
            }
        }
    }
    (items, modules)
}

#[test]
fn declared_dependencies_are_kernel_safe() {
    let raw = fs::read_to_string(manifest_dir().join("Cargo.toml")).expect("read Cargo.toml");
    let doc: toml::Value = raw.parse().expect("parse Cargo.toml");

    let deps = doc["dependencies"].as_table().expect("[dependencies]");
    for name in deps.keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "wind-kernel must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }

    if let Some(dev) = doc
        .get("dev-dependencies")
        .and_then(|value| value.as_table())
    {
        for name in dev.keys() {
            assert!(
                ALLOWED_DEV_DEPENDENCIES.contains(&name.as_str()),
                "wind-kernel dev-dependencies must stay test-only; found {name:?}"
            );
        }
    }
}

#[test]
fn modules_and_public_items_match_the_reviewed_surface() {
    let (items, modules) = declared_surface();

    let allowed_modules: BTreeSet<String> = ALLOWED_MODULES.iter().map(|m| m.to_string()).collect();
    let unexpected_modules: Vec<&String> = modules.difference(&allowed_modules).collect();
    assert!(
        unexpected_modules.is_empty(),
        "new kernel modules require review in kernel_purity.rs: {unexpected_modules:?}"
    );
    let missing_modules: Vec<&String> = allowed_modules.difference(&modules).collect();
    assert!(
        missing_modules.is_empty(),
        "required kernel modules disappeared: {missing_modules:?}"
    );

    let allowed_items: BTreeSet<String> =
        ALLOWED_PUBLIC_ITEMS.iter().map(|i| i.to_string()).collect();
    let unexpected_items: Vec<&String> = items.difference(&allowed_items).collect();
    assert!(
        unexpected_items.is_empty(),
        "new public kernel items require review in kernel_purity.rs: {unexpected_items:?}"
    );
    let missing_items: Vec<&String> = allowed_items.difference(&items).collect();
    assert!(
        missing_items.is_empty(),
        "required kernel public items disappeared: {missing_items:?}"
    );
}

#[test]
fn source_has_no_infrastructure_or_business_vocabulary() {
    let mut violations = Vec::new();
    for file in src_files() {
        let text = fs::read_to_string(&file).expect("read kernel source");
        let code = strip_comments(&text);
        for pattern in FORBIDDEN_SOURCE_PATTERNS {
            if code.contains(pattern) {
                violations.push(format!("{} contains {pattern:?}", file.display()));
            }
        }
        for concept in FORBIDDEN_BUSINESS_TYPES {
            if code.contains(concept) {
                violations.push(format!(
                    "{} contains business concept {concept:?}",
                    file.display()
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "kernel purity violations:\n{}",
        violations.join("\n")
    );
}
