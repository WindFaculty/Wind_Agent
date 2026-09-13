//! P01 — module boundaries.
//!
//! Policy 1: forbidden module names (report §5.18/§27): `service.rs`,
//! `types.rs`, `utils.rs`, `helper(s).rs`, `manager.rs`, `common.rs`,
//! `misc.rs`. Existing files are recorded as debt; new ones fail.
//!
//! Policy 2: capability layers adopted from P03 on (`domain/`, `ports/`) must
//! not import outer layers (`execution/`, `completion/`, `termination/`, ...).
//! The rule activates only for crates that already use that folder layout, so
//! it is in place before the Agent decomposition starts.

use std::collections::BTreeSet;
use std::fs;

use wind_architecture_tests::{debt_file_path, production_rs_files, repo_relative, strip_comments};
use wind_cli::deps::DebtFile;

const FORBIDDEN_MODULE_NAMES: &[&str] = &[
    "service", "manager", "helper", "helpers", "utils", "util", "common", "misc", "types",
];

const OUTER_LAYERS: &[&str] = &[
    "execution",
    "completion",
    "termination",
    "verification",
    "recovery",
    "cancellation",
    "facade",
    "adapters",
    "platform",
];

const INNER_LAYERS: &[&str] = &["domain", "ports"];

fn layer_of(relative: &str) -> Option<&'static str> {
    let after_src = relative.split("/src/").nth(1)?;
    let first = after_src.split('/').next()?;
    INNER_LAYERS.iter().copied().find(|layer| *layer == first)
}

#[test]
fn forbidden_module_names_are_recorded_as_debt() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let recorded: BTreeSet<&str> = debt
        .module_boundary_debt
        .iter()
        .filter(|entry| entry.rule.as_deref() == Some("forbidden_module_name"))
        .map(|entry| entry.path.as_str())
        .collect();

    let mut seen = BTreeSet::new();
    let mut violations = Vec::new();
    for file in production_rs_files() {
        let relative = repo_relative(&file);
        let stem = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        if !FORBIDDEN_MODULE_NAMES.contains(&stem) {
            continue;
        }
        if recorded.contains(relative.as_str()) {
            seen.insert(relative);
        } else {
            violations.push(format!(
                "{relative} uses forbidden module name {stem:?}; rename/colocate it instead of adding debt"
            ));
        }
    }

    for entry in &debt.module_boundary_debt {
        if entry.rule.as_deref() != Some("forbidden_module_name") {
            continue;
        }
        if !seen.contains(entry.path.as_str()) {
            violations.push(format!(
                "stale module-boundary debt entry {}: no longer violated; remove it",
                entry.path
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "module-boundary violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn adopted_capability_layers_do_not_import_outer_layers() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let recorded: BTreeSet<&str> = debt
        .module_boundary_debt
        .iter()
        .filter(|entry| entry.rule.as_deref() == Some("layer_direction"))
        .map(|entry| entry.path.as_str())
        .collect();

    let mut matched = BTreeSet::new();
    let mut violations = Vec::new();
    for file in production_rs_files() {
        let relative = repo_relative(&file);
        let Some(layer) = layer_of(&relative) else {
            continue;
        };
        let text = fs::read_to_string(&file).expect("read production source");
        let code = strip_comments(&text);
        for outer in OUTER_LAYERS {
            let needle = format!("crate::{outer}");
            if !code.contains(&needle) {
                continue;
            }
            matched.insert(relative.clone());
            if !recorded.contains(relative.as_str()) {
                violations.push(format!(
                    "{relative} ({layer}/) imports outer layer {needle:?}; invert the dependency"
                ));
            }
        }
    }

    for entry in &debt.module_boundary_debt {
        if entry.rule.as_deref() != Some("layer_direction") {
            continue;
        }
        if !matched.contains(entry.path.as_str()) {
            violations.push(format!(
                "stale layer-direction debt entry {}: no longer violated; remove it",
                entry.path
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "capability layer violations:\n{}",
        violations.join("\n")
    );
}
