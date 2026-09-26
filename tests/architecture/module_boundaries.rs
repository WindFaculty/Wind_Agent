//! P01 — module boundaries.
//!
//! Policy 1: forbidden module names (report §5.18/§27): `service.rs`,
//! `types.rs`, `utils.rs`, `helper(s).rs`, `manager.rs`, `common.rs`,
//! `misc.rs`. Existing files are recorded as debt; new ones fail.
//!
//! Policy 2: capability layers adopted from P03 on (`domain/`, `ports/`) must
//! not import outer layers. `OUTER_LAYERS` is the enforced set: the workspace
//! layer names plus the four wind-model layers that sit above `ports/`
//! (`catalog`, `routing`, `streaming`, `application`). The rule activates only
//! for crates that already use that folder layout, so it is in place before the
//! Agent decomposition starts.

use std::collections::BTreeSet;
use std::fs;

use wind_architecture_tests::{debt_file_path, production_rs_files, repo_relative, strip_comments};
use wind_cli::deps::DebtFile;

const FORBIDDEN_MODULE_NAMES: &[&str] = &[
    "service", "manager", "helper", "helpers", "utils", "util", "common", "misc", "types",
];

/// Workspace layers every inner layer must stay clear of.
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

/// wind-model layers, and which inner layer may import which.
///
/// The rule is the declared graph (`ARCHITECTURE.md` "Dependency direction"):
/// `kernel <- domain/ <- catalog/ <- ports/ <- routing/ <- ...`. An inner layer
/// may import the layers to its LEFT, never the ones to its right. `ports/` sits
/// to the right of `catalog/`, so `ports -> catalog` is legal by the graph and
/// `ports/provider_port.rs` uses it — one uniform set for both inner layers
/// would be stricter than the graph it claims to enforce.
const LAYER_EDGES: &[(&str, &[&str])] = &[
    // `domain` is leftmost: nothing from this crate.
    (
        "domain",
        &["catalog", "routing", "streaming", "application"],
    ),
    // `catalog` is left of `ports`, so it is not an outer layer for `ports`.
    ("ports", &["routing", "streaming", "application"]),
];

/// Outer layers `inner_layer` must not import: its own right-hand neighbours
/// plus every workspace layer.
fn forbidden_for(inner_layer: &str) -> Vec<&'static str> {
    let own = LAYER_EDGES
        .iter()
        .find(|(layer, _)| *layer == inner_layer)
        .map(|(_, layers)| *layers)
        .unwrap_or(&[]);
    OUTER_LAYERS
        .iter()
        .copied()
        .chain(own.iter().copied())
        .collect()
}

const INNER_LAYERS: &[&str] = &["domain", "ports"];

fn layer_of(relative: &str) -> Option<&'static str> {
    let after_src = relative.split("/src/").nth(1)?;
    let first = after_src.split('/').next()?;
    INNER_LAYERS.iter().copied().find(|layer| *layer == first)
}

/// `crate::<layer>` needles that `code` actually imports and `inner_layer` is
/// forbidden to import.
///
/// Split out of `adopted_capability_layers_do_not_import_outer_layers` so the
/// rule can be proven to bite on a synthetic source: a clean workspace must not
/// be the only reason the assertion passes.
fn outer_layer_imports(inner_layer: &str, code: &str) -> Vec<String> {
    forbidden_for(inner_layer)
        .into_iter()
        .map(|outer| format!("crate::{outer}"))
        .filter(|needle| code.contains(needle.as_str()))
        .collect()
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
        for needle in outer_layer_imports(layer, &code) {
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

/// The workspace being clean must not be the only reason Policy 2 passes: the
/// layers to the right of each inner layer have to be detected like any other
/// outer layer, otherwise the rule can be widened by accident. Same shape as
/// `cyclic_dependencies::synthetic_cycle_is_detected`.
#[test]
fn synthetic_outer_layer_import_is_detected() {
    let code = strip_comments(
        "use crate::domain::error::ProviderError;\n\
         use crate::catalog::static_catalog::builtin;\n\
         use crate::routing::budget::BudgetLedger;\n\
         use crate::streaming::assembler::StreamAssembler;\n\
         use crate::application::dispatch::dispatch;\n\
         // crate::platform::sqlite is documentation, not an import\n",
    );
    assert_eq!(
        outer_layer_imports("domain", &code),
        vec![
            "crate::catalog".to_string(),
            "crate::routing".to_string(),
            "crate::streaming".to_string(),
            "crate::application".to_string(),
        ],
        "every layer right of domain/ must be detected, and inner layers / doc comments must not be"
    );
    // `catalog` is LEFT of `ports` in the declared graph, so `ports ->
    // catalog` is legal and must not be reported.
    assert_eq!(
        outer_layer_imports("ports", &code),
        vec![
            "crate::routing".to_string(),
            "crate::streaming".to_string(),
            "crate::application".to_string(),
        ],
        "ports/ sits right of catalog/, so a catalog import is allowed there"
    );
}
