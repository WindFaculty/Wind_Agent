//! P18.4 adapter: map the P17 code index into a deterministic
//! [`ArchitectureFacts`] bundle for the Context Planner.
//!
//! This is the only place that knows both the index domain and the planner
//! domain; `wind-context` never depends on `wind-code-intelligence`. Nothing
//! here guesses: routing targets that do not resolve to an indexed file or
//! directory are dropped, and package roots outside the workspace member list
//! are ignored (fixture workspaces are not architecture).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use wind_code_intelligence::{
    language, CodeIndex, DocumentationRecord, IntelligenceError, PackageRecord, RelationKind,
};
use wind_context::planner::{
    ArchitectureFacts, CapabilityFacts, FactDocument, FactFile, FactResponsibility, FactSymbol,
};

/// Resolve exact crate ownership from the generated capability catalog.
/// Nested capabilities and capabilities sharing a root cannot be inferred
/// from directory prefixes. An exempt or foreign package retains its root;
/// it is never assigned a guessed capability ID.
pub fn capability_area(root: &str, package: &str) -> String {
    let _ = package;
    let normalized = normalize_member(root);
    catalog_entry(&normalized)
        .and_then(|capability| capability["id"].as_str())
        .map(str::to_string)
        .unwrap_or(normalized)
}

/// The catalog `root` of the capability owning this crate.
///
/// The ID is not the directory: `intelligence` is rooted at `features/coding`,
/// `memory` at `agent/memory`, `adapters` at `infrastructure/adapters`. Only
/// three of the twenty-one capabilities have an ID equal to their root, so a
/// document lookup keyed on the ID finds the capability's own README for those
/// three and silently drops it for the other eighteen.
pub fn capability_root(package_root: &str) -> Option<String> {
    let normalized = normalize_member(package_root);
    catalog_entry(&normalized)
        .and_then(|capability| capability["root"].as_str())
        .map(normalize_member)
}

/// The one catalog entry that owns this crate, if exactly one claims it.
fn catalog_entry(package_root: &str) -> Option<&serde_json::Value> {
    static CATALOG: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    let catalog = CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../docs/architecture/capability-catalog.json"
        )))
        .expect("generated capability catalog must be valid JSON")
    });
    let owners: Vec<&serde_json::Value> = catalog["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|capability| {
            capability["crates"].as_array().is_some_and(|crates| {
                crates
                    .iter()
                    .any(|member| member.as_str() == Some(package_root))
            })
        })
        .collect();
    match owners.as_slice() {
        [owner] => Some(owner),
        _ => None,
    }
}

/// Workspace member package roots from the root `Cargo.toml`
/// (`[workspace].members`). One-level `*` globs are expanded; entries keep
/// `/` separators. A missing manifest yields an empty list.
pub fn workspace_member_roots(root: &Path) -> Result<Vec<String>, IntelligenceError> {
    let manifest = root.join("Cargo.toml");
    if !manifest.is_file() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&manifest).map_err(|error| IntelligenceError::Io {
        message: format!("cannot read {}: {error}", manifest.display()),
    })?;
    let entries = parse_workspace_members(&text);
    let mut expanded = BTreeSet::new();
    for entry in entries {
        expand_member(root, &entry, &mut expanded);
    }
    Ok(expanded.into_iter().collect())
}

fn parse_workspace_members(text: &str) -> Vec<String> {
    let mut in_workspace = false;
    let mut collecting = false;
    let mut buffer = String::new();
    let mut entries = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace = trimmed.starts_with("[workspace");
            collecting = false;
            continue;
        }
        if !in_workspace {
            continue;
        }
        if !collecting {
            let Some(rest) = trimmed.strip_prefix("members") else {
                continue;
            };
            let Some(rest) = rest.trim_start().strip_prefix('=') else {
                continue;
            };
            collecting = true;
            buffer.push_str(rest);
        } else {
            buffer.push_str(trimmed);
        }
        if collecting {
            if buffer.contains(']') {
                collecting = false;
            }
            entries.extend(quoted(&buffer));
            buffer.clear();
        }
    }
    entries
}

fn quoted(text: &str) -> Vec<String> {
    text.split('"')
        .skip(1)
        .step_by(2)
        .map(|entry| entry.trim().trim_matches(',').trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Expand one member entry; a `*` segment matches exactly one directory.
fn expand_member(root: &Path, entry: &str, out: &mut BTreeSet<String>) {
    if !entry.contains('*') {
        let normalized = normalize_member(entry);
        if !normalized.is_empty() {
            out.insert(normalized);
        }
        return;
    }
    let segments: Vec<&str> = entry.split('/').collect();
    let mut candidates = vec![root.to_path_buf()];
    for segment in segments {
        let mut next = Vec::new();
        for candidate in &candidates {
            if segment.contains('*') {
                let Ok(entries) = fs::read_dir(candidate) else {
                    continue;
                };
                let mut names: Vec<String> = entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
                    .filter(|name| glob_match(segment, name))
                    .collect();
                names.sort();
                for name in names {
                    next.push(candidate.join(name));
                }
            } else {
                next.push(candidate.join(segment));
            }
        }
        candidates = next;
    }
    for candidate in candidates {
        if let Ok(relative) = candidate.strip_prefix(root) {
            let normalized = normalize_member(&relative.to_string_lossy());
            if !normalized.is_empty() {
                out.insert(normalized);
            }
        }
    }
}

fn glob_match(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((prefix, suffix)) => {
            name.starts_with(prefix)
                && name.ends_with(suffix)
                && name.len() >= prefix.len() + suffix.len()
        }
    }
}

fn normalize_member(entry: &str) -> String {
    entry.replace('\\', "/").trim_matches('/').to_string()
}

/// Build the planner facts from one index snapshot. `member_roots` are
/// workspace-relative package roots (`core/agent/wind-agent`); an empty list
/// includes every package in the index.
pub fn architecture_facts(
    index: &CodeIndex,
    workspace: &str,
    member_roots: &[String],
) -> ArchitectureFacts {
    let snapshot = index.snapshot();
    let selected: Vec<String> = if member_roots.is_empty() {
        snapshot
            .packages()
            .iter()
            .map(|package| package.root.clone())
            .collect()
    } else {
        member_roots
            .iter()
            .map(|root| normalize_member(root))
            .collect()
    };
    let mut roots = selected.clone();
    roots.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    let mut facts = ArchitectureFacts::new(workspace.to_string());
    let mut root_package: BTreeMap<String, String> = BTreeMap::new();
    for package in snapshot.packages() {
        root_package
            .entry(normalize_member(&package.root))
            .or_insert_with(|| package.name.clone());
    }

    let mut imports: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in index.edges_of_kind(RelationKind::Imports) {
        let (Some(from), Some(to)) = (edge.from().as_file(), edge.to().as_file()) else {
            continue;
        };
        let (Some(from_owner), Some(to_owner)) = (owner_root(from, &roots), owner_root(to, &roots))
        else {
            continue;
        };
        let Some(target_package) = root_package.get(to_owner) else {
            continue;
        };
        if from_owner != to_owner {
            imports
                .entry(from_owner.to_string())
                .or_default()
                .insert(target_package.clone());
        }
    }

    let mut calls: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in index.edges_of_kind(RelationKind::Calls) {
        let (Some(from), Some(to)) = (edge.from().as_symbol(), edge.to().as_symbol()) else {
            continue;
        };
        let (Some(from_file), Some(to_file)) = (
            snapshot.symbol(from).map(|symbol| symbol.path.as_str()),
            snapshot.symbol(to).map(|symbol| symbol.path.as_str()),
        ) else {
            continue;
        };
        let (Some(from_owner), Some(to_owner)) =
            (owner_root(from_file, &roots), owner_root(to_file, &roots))
        else {
            continue;
        };
        let Some(target_package) = root_package.get(to_owner) else {
            continue;
        };
        if from_owner != to_owner {
            calls
                .entry(from_owner.to_string())
                .or_default()
                .insert(target_package.clone());
        }
    }

    let mut packages: Vec<&PackageRecord> = snapshot
        .packages()
        .iter()
        .filter(|package| {
            let normalized = normalize_member(&package.root);
            selected.iter().any(|root| root == &normalized)
        })
        .collect();
    packages.sort_by(|a, b| a.name.cmp(&b.name));

    for package in packages {
        let root = normalize_member(&package.root);
        let area = capability_area(&root, &package.name);
        let mut capability = CapabilityFacts {
            package: package.name.clone(),
            area,
            root: root.clone(),
            dependencies: package.dependencies.clone(),
            imports: imports
                .get(&root)
                .map(|owners| owners.iter().cloned().collect())
                .unwrap_or_default(),
            calls: calls
                .get(&root)
                .map(|owners| owners.iter().cloned().collect())
                .unwrap_or_default(),
            modules: Vec::new(),
            files: Vec::new(),
            symbols: Vec::new(),
            documents: Vec::new(),
            entry_points: Vec::new(),
        };

        let mut modules = BTreeSet::new();
        for file in snapshot.files() {
            if !under_root(&file.path, &root) {
                continue;
            }
            let test = is_test_path(&file.path);
            if !test {
                for directory in directories_of(&file.path) {
                    if under_or_equal(&directory, &root) && directory != root {
                        modules.insert(directory);
                    }
                }
            }
            capability.files.push(FactFile {
                path: file.path.clone(),
                content_hash: file.content_hash.to_string(),
                test,
            });
        }
        capability.modules = modules.into_iter().collect();

        for symbol in snapshot.symbols() {
            if !under_root(&symbol.path, &root) {
                continue;
            }
            capability.symbols.push(FactSymbol {
                name: symbol.name.clone(),
                qualified_name: symbol.qualified_name.clone(),
                path: symbol.path.clone(),
                test: is_test_path(&symbol.path),
            });
        }

        for document in snapshot.documentation() {
            if document_owner(document, &root, capability_root(&root).as_deref()) {
                capability
                    .documents
                    .push(map_document(index, document, &root));
            }
        }

        for path in ["src/lib.rs", "src/main.rs"] {
            let candidate = normalize_member(&format!("{root}/{path}"));
            if snapshot.file(&candidate).is_some() {
                capability.entry_points.push(candidate);
            }
        }
        let bin = format!("{root}/src/bin/");
        for file in snapshot.files() {
            if file.path.starts_with(&bin) {
                capability.entry_points.push(file.path.clone());
            }
        }

        capability.files.sort_by(|a, b| a.path.cmp(&b.path));
        capability.symbols.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.qualified_name.cmp(&b.qualified_name))
        });
        capability.entry_points.sort();
        capability.entry_points.dedup();
        facts.capabilities.push(capability);
    }

    facts
        .capabilities
        .sort_by(|a, b| a.area.cmp(&b.area).then_with(|| a.package.cmp(&b.package)));
    facts
}

/// A document belongs to a capability when it sits inside its root, or when
/// it sits directly in the capability directory (`core/kernel/README.md`
/// belongs to `core/kernel/wind-kernel`). Documents outside every capability
/// (workspace README, `docs/`) are not architecture facts.
///
/// The capability directory is the catalog `root`, not the ID: only `agent`,
/// `features` and `runtime` have the two equal, so keying this on the ID drops
/// the declared routing table of the other eighteen capabilities and leaves the
/// router ranking on symbol and path noise alone.
fn document_owner(
    document: &DocumentationRecord,
    root: &str,
    capability_root: Option<&str>,
) -> bool {
    if under_root(&document.path, root) {
        return true;
    }
    let Some((directory, _)) = document.path.rsplit_once('/') else {
        return false;
    };
    Some(directory) == capability_root
}

fn map_document(index: &CodeIndex, document: &DocumentationRecord, root: &str) -> FactDocument {
    let snapshot = index.snapshot();
    let responsibilities = document
        .routing_rows
        .iter()
        .filter_map(|row| {
            let targets: Vec<String> = row
                .targets
                .iter()
                .filter_map(|target| resolve_target(snapshot, root, target))
                .collect();
            if targets.is_empty() {
                return None;
            }
            Some(FactResponsibility {
                label: row.label.clone(),
                targets,
            })
        })
        .collect();
    FactDocument {
        path: document.path.clone(),
        headings: document.headings.clone(),
        responsibilities,
        invariants: document.invariants.clone(),
    }
}

fn resolve_target(
    snapshot: &wind_code_intelligence::IndexSnapshot,
    root: &str,
    target: &str,
) -> Option<String> {
    let target = target.trim().trim_end_matches('/');
    if target.is_empty() || target.contains('<') || target.contains('*') || target.contains('{') {
        return None;
    }
    let relative = normalize_member(&format!("{root}/{target}"));
    let standalone = normalize_member(target);
    for candidate in [&relative, &standalone] {
        if snapshot.file(candidate).is_some() {
            return Some(candidate.clone());
        }
        let prefix = format!("{candidate}/");
        if snapshot
            .files()
            .iter()
            .any(|file| file.path.starts_with(&prefix))
        {
            return Some(candidate.clone());
        }
    }
    None
}

fn owner_root<'a>(path: &str, roots: &'a [String]) -> Option<&'a str> {
    roots
        .iter()
        .find(|root| under_root(path, root))
        .map(String::as_str)
}

fn under_root(path: &str, root: &str) -> bool {
    root.is_empty() || path == root || path.starts_with(&format!("{root}/"))
}

fn under_or_equal(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

fn directories_of(path: &str) -> Vec<String> {
    let mut directories = Vec::new();
    let mut current = path;
    while let Some((parent, _)) = current.rsplit_once('/') {
        directories.push(parent.to_string());
        current = parent;
    }
    directories
}

fn is_test_path(path: &str) -> bool {
    path.starts_with("tests/")
        || path.contains("/tests/")
        || path.starts_with("benches/")
        || path.contains("/benches/")
}

/// Normalize a target path the same way the index does.
pub fn normalize(path: &str) -> String {
    language::normalize_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_crate_resolves_to_its_declared_owner() {
        let catalog: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../docs/architecture/capability-catalog.json"
        )))
        .unwrap();
        let mut members = BTreeSet::new();
        for capability in catalog["capabilities"].as_array().unwrap() {
            let id = capability["id"].as_str().unwrap();
            for member in capability["crates"].as_array().unwrap() {
                let path = member.as_str().unwrap();
                assert!(members.insert(path), "ambiguous catalog ownership: {path}");
                assert_eq!(capability_area(path, ""), id);
            }
        }
        assert!(!members.is_empty());
    }

    /// The routing table lives in the capability's own `README.md`, at its
    /// catalog root. Keying the lookup on the ID instead dropped that README for
    /// every capability whose ID is not its directory, which is all but three.
    #[test]
    fn a_capability_owns_the_document_at_its_catalog_root() {
        let readme = DocumentationRecord {
            path: "features/coding/README.md".to_string(),
            kind: wind_code_intelligence::DocumentationKind::Readme,
            headings: Vec::new(),
            routing_targets: Vec::new(),
            routing_rows: Vec::new(),
            invariants: Vec::new(),
        };
        let crate_root = "features/coding/wind-code-intelligence";
        assert_eq!(capability_area(crate_root, ""), "intelligence");
        assert_ne!(capability_area(crate_root, ""), "features/coding");
        assert!(document_owner(
            &readme,
            crate_root,
            capability_root(crate_root).as_deref()
        ));
        // The parent capability keeps its own README, and nothing else.
        assert!(!document_owner(
            &readme,
            "features/recording/wind-capture",
            capability_root("features/recording/wind-capture").as_deref()
        ));
        // A document outside every capability is not an architecture fact.
        assert!(!document_owner(
            &readme,
            "features/coding/wind-code-intelligence",
            Some("features/local-decision")
        ));
    }

    #[test]
    fn capability_areas_follow_exact_catalog_membership() {
        assert_eq!(capability_area("agent/wind-agent", "wind-agent"), "agent");
        assert_eq!(
            capability_area("infrastructure/adapters/wind-adapters", "wind-adapters"),
            "adapters"
        );
        assert_eq!(capability_area("apps/cli", "wind-cli"), "apps/cli");
        assert_eq!(
            capability_area("tests/support/wind-fixtures", "wind-fixtures"),
            "tests/support/wind-fixtures"
        );
        assert_eq!(
            capability_area(
                "integrations/sdk/wind-integration-sdk",
                "wind-integration-sdk"
            ),
            "integrations"
        );
        assert_eq!(
            capability_area("features/recording/wind-capture", "wind-capture"),
            "features"
        );
        assert_eq!(
            capability_area(
                "features/coding/wind-code-intelligence",
                "wind-code-intelligence"
            ),
            "intelligence"
        );
        assert_eq!(capability_area("apps/desktop", "wind-desktop"), "desktop");
        assert_eq!(capability_area("apps/host", "wind-host"), "host");
        assert_eq!(
            capability_area("apps/supervisor", "wind-supervisor"),
            "supervisor"
        );
        assert_eq!(
            capability_area("features/coding/unknown", "unknown"),
            "features/coding/unknown"
        );
    }

    #[test]
    fn workspace_members_are_parsed_with_globs() {
        let text = "[workspace]\nresolver = \"2\"\nmembers = [\n    \"core/kernel/wind-kernel\",\n    \"crates/*\",\n]\n\n[profile.release]\n";
        let entries = parse_workspace_members(text);
        assert_eq!(entries, vec!["core/kernel/wind-kernel", "crates/*"]);
        assert!(glob_match("wind-*", "wind-fixtures"));
        assert!(!glob_match("wind-*", "fixtures"));
        assert!(glob_match("a*b", "axb"));
        assert!(!glob_match("a*b", "axc"));
    }

    #[test]
    fn test_paths_never_route() {
        assert!(is_test_path("core/agent/wind-agent/tests/completion.rs"));
        assert!(is_test_path("tests/architecture/ai_navigation.rs"));
        assert!(!is_test_path("core/agent/wind-agent/src/completion.rs"));
    }
}
