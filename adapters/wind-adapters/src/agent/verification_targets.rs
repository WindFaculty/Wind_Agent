//! P20.4 targeted verification planner: implements the agent's
//! [`VerificationTargetPort`] over the code-intelligence index.
//!
//! ```text
//! changed file
//!    -> symbols in file
//!    -> tested_by edges
//!    -> targeted test commands
//! fallback
//!    -> path/name test heuristic
//!    -> language checker for the changed files
//! ```
//!
//! Commands are fixed shapes (`cargo test`, `cargo check`, `python -m
//! pytest`, `python -m py_compile`); no model text reaches the command line.

use crate::intelligence::index::WorkspaceIntelligence;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use wind_agent::{VerificationCriterion, VerificationTarget, VerificationTargetPort};
use wind_code_intelligence::{CodeIndex, CodeIntelligencePort, NodeRef, PackageRecord};

const MAX_TARGETED_TESTS: usize = 6;
const MAX_FALLBACK_CHECKS: usize = 2;
const MAX_COMPILE_PATHS: usize = 20;

pub struct IntelligenceVerificationTargets {
    intelligence: Arc<WorkspaceIntelligence>,
}

impl IntelligenceVerificationTargets {
    pub fn new(intelligence: Arc<WorkspaceIntelligence>) -> Self {
        Self { intelligence }
    }

    fn targets(&self, changed_paths: &[String]) -> Vec<VerificationTarget> {
        let Ok(index) = self.intelligence.index() else {
            return Vec::new();
        };
        let mut targets = Vec::new();
        let mut mapped: BTreeSet<String> = BTreeSet::new();
        let mut rust_files: Vec<String> = Vec::new();
        let mut python_files: Vec<String> = Vec::new();
        for path in changed_paths {
            let normalized = wind_code_intelligence::language::normalize_path(path);
            if normalized.to_ascii_lowercase().ends_with(".rs") {
                rust_files.push(normalized.clone());
            } else if normalized.to_ascii_lowercase().ends_with(".py") {
                python_files.push(normalized.clone());
            }
            let mut covered = false;
            for symbol in index.snapshot().symbols_in_file(&normalized) {
                let node = NodeRef::symbol(symbol.symbol_id.clone());
                for test in index.tests_for(&node) {
                    covered = true;
                    if targets.len() >= MAX_TARGETED_TESTS {
                        break;
                    }
                    if !mapped.insert(format!("{}::{}", test.path, test.qualified_name)) {
                        continue;
                    }
                    if let Some(target) = test_target(&index, &test.path, &test.qualified_name) {
                        targets.push(target);
                    }
                }
            }
            if !covered {
                for target in heuristic_targets(&index, &normalized) {
                    if targets.len() >= MAX_TARGETED_TESTS {
                        break;
                    }
                    if mapped.insert(format!("{}::{}", target.reason, target.paths.join(","))) {
                        targets.push(target);
                    }
                }
            }
        }
        if targets.is_empty() {
            targets.extend(fallback_checks(&index, &rust_files, &python_files));
        }
        if targets.is_empty() && changed_paths.is_empty() {
            targets.extend(workspace_check(&self.intelligence));
        }
        targets
    }
}

impl VerificationTargetPort for IntelligenceVerificationTargets {
    fn targets_for_changed(&self, changed_paths: &[String]) -> Vec<VerificationTarget> {
        self.targets(changed_paths)
    }
}

/// One mapped test as a targeted command.
fn test_target(index: &CodeIndex, path: &str, qualified_name: &str) -> Option<VerificationTarget> {
    let criterion = if path.to_ascii_lowercase().ends_with(".py") {
        let node_id = format!("{path}::{}", qualified_name.replace('.', "::"));
        VerificationCriterion {
            criterion_id: "targeted".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: json!({
                "executable": "python",
                "args": ["-m", "pytest", "-q", node_id],
            }),
        }
    } else {
        let package = package_for(index, path);
        let mut args = vec!["test".to_string()];
        if let Some(package) = &package {
            args.push("-p".to_string());
            args.push(package.clone());
        }
        args.push(qualified_name.to_string());
        VerificationCriterion {
            criterion_id: "targeted".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: json!({"executable": "cargo", "args": args}),
        }
    };
    Some(VerificationTarget {
        reason: "tested_by edge".to_string(),
        paths: vec![path.to_string()],
        criterion,
    })
}

/// Path/name heuristic when the graph has no tested_by edge: a test file whose
/// stem mirrors the changed file (`src/alpha.rs` -> `tests/alpha.rs`).
fn heuristic_targets(index: &CodeIndex, changed_path: &str) -> Vec<VerificationTarget> {
    let file = changed_path.rsplit('/').next().unwrap_or(changed_path);
    let stem = file.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(file);
    if stem.is_empty() || matches!(stem, "lib" | "main" | "mod" | "__init__") {
        return Vec::new();
    }
    let lower = stem.to_ascii_lowercase();
    let mut targets = Vec::new();
    for test in index.snapshot().tests() {
        let candidate = test
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&test.path)
            .to_ascii_lowercase();
        let candidate_stem = candidate
            .rsplit_once('.')
            .map(|(stem, _)| stem)
            .unwrap_or(candidate.as_str());
        let matches = candidate_stem == lower
            || candidate_stem == format!("test_{lower}")
            || candidate_stem == format!("{lower}_test")
            || candidate_stem == format!("{lower}_tests");
        if !matches {
            continue;
        }
        if let Some(target) = test_target(index, &test.path, &test.qualified_name) {
            targets.push(VerificationTarget {
                reason: "path heuristic".to_string(),
                paths: vec![test.path.clone()],
                criterion: target.criterion,
            });
        }
    }
    targets.truncate(MAX_TARGETED_TESTS);
    targets
}

/// Language checker for changed files when no test maps to them.
fn fallback_checks(
    index: &CodeIndex,
    rust_files: &[String],
    python_files: &[String],
) -> Vec<VerificationTarget> {
    let mut targets = Vec::new();
    if !rust_files.is_empty() {
        let mut packages: BTreeSet<Option<String>> = BTreeSet::new();
        for path in rust_files {
            packages.insert(package_for(index, path));
        }
        for package in packages.into_iter().take(MAX_FALLBACK_CHECKS) {
            let mut args = vec!["check".to_string()];
            if let Some(package) = &package {
                args.push("-p".to_string());
                args.push(package.clone());
            }
            targets.push(VerificationTarget {
                reason: "language checker fallback".to_string(),
                paths: rust_files.to_vec(),
                criterion: VerificationCriterion {
                    criterion_id: "fallback".to_string(),
                    kind: "command_exit_zero".to_string(),
                    required: true,
                    params: json!({"executable": "cargo", "args": args}),
                },
            });
        }
    }
    if targets.is_empty() && !python_files.is_empty() {
        let mut args = vec!["-m".to_string(), "py_compile".to_string()];
        args.extend(python_files.iter().take(MAX_COMPILE_PATHS).cloned());
        targets.push(VerificationTarget {
            reason: "language checker fallback".to_string(),
            paths: python_files.to_vec(),
            criterion: VerificationCriterion {
                criterion_id: "fallback".to_string(),
                kind: "command_exit_zero".to_string(),
                required: true,
                params: json!({"executable": "python", "args": args}),
            },
        });
    }
    targets
}

/// No path-bearing mutation (for example a bare `exec`): verify the whole
/// workspace only when it is a Cargo workspace. Anything else stays underived
/// so the turn fails instead of pretending to verify.
fn workspace_check(intelligence: &WorkspaceIntelligence) -> Vec<VerificationTarget> {
    if !intelligence.root().join("Cargo.toml").is_file() {
        return Vec::new();
    }
    vec![VerificationTarget {
        reason: "workspace checker fallback".to_string(),
        paths: Vec::new(),
        criterion: VerificationCriterion {
            criterion_id: "fallback".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: json!({"executable": "cargo", "args": ["check"]}),
        },
    }]
}

fn package_for(index: &CodeIndex, path: &str) -> Option<String> {
    index
        .snapshot()
        .packages()
        .iter()
        .filter(|package| package_contains(package, path))
        .max_by_key(|package| package.root.len())
        .map(|package| package.name.clone())
}

fn package_contains(package: &PackageRecord, path: &str) -> bool {
    if package.root.is_empty() {
        return true;
    }
    path == package.root || path.starts_with(&format!("{}/", package.root))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_matched_by_longest_root() {
        let package = PackageRecord {
            name: "alpha".to_string(),
            manifest_path: "alpha/Cargo.toml".to_string(),
            root: "alpha".to_string(),
            dependencies: Vec::new(),
        };
        assert!(package_contains(&package, "alpha/src/lib.rs"));
        assert!(!package_contains(&package, "beta/src/lib.rs"));
    }
}
