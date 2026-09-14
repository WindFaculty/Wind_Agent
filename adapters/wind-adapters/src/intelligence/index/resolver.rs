//! Cross-file relation resolution (P17.5). Conservative by design: an edge is
//! only created when the target is unambiguous. Unresolved names stay
//! unresolved — the index never guesses.

use crate::intelligence::FileFacts;
use std::collections::{BTreeMap, BTreeSet};
use wind_code_intelligence::{
    language, Edge, ImportRecord, IndexSnapshot, Language, NodeRef, PackageRecord, RelationKind,
    SnapshotParts, SymbolKind, SymbolRecord,
};

const FUNCTION_KINDS: &[SymbolKind] = &[SymbolKind::Function];
const REFERENCE_KINDS: &[SymbolKind] = &[
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::TypeAlias,
    SymbolKind::Function,
    SymbolKind::Const,
    SymbolKind::Static,
    SymbolKind::Module,
];
const TYPE_KINDS: &[SymbolKind] = &[
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::TypeAlias,
];

/// Resolve one workspace's raw facts into a deterministic snapshot.
pub fn resolve_snapshot(facts: &[FileFacts]) -> IndexSnapshot {
    let mut files = Vec::new();
    let mut symbols: Vec<SymbolRecord> = Vec::new();
    let mut tests = Vec::new();
    let mut configs = Vec::new();
    let mut documentation = Vec::new();
    let mut packages = Vec::new();
    for fact in facts {
        files.push(fact.file.clone());
        symbols.extend(fact.symbols.iter().cloned());
        tests.extend(fact.tests.iter().cloned());
        if let Some(config) = &fact.config {
            configs.push(config.clone());
        }
        if let Some(document) = &fact.documentation {
            documentation.push(document.clone());
        }
        if let Some(package) = &fact.package {
            packages.push(package.clone());
        }
    }

    let file_paths: BTreeSet<&str> = files.iter().map(|file| file.path.as_str()).collect();
    let symbols_by_id: BTreeMap<&str, &SymbolRecord> = symbols
        .iter()
        .map(|symbol| (symbol.symbol_id.as_str(), symbol))
        .collect();
    let symbols_by_name = group_by_name(&symbols);
    let symbols_by_file = group_by_file(&symbols);
    let test_symbols: BTreeMap<(&str, &str), &SymbolRecord> = tests
        .iter()
        .filter_map(|test| {
            symbols_by_file
                .get(test.path.as_str())
                .into_iter()
                .flatten()
                .copied()
                .find(|symbol| {
                    symbol.kind == SymbolKind::Function
                        && symbol.qualified_name == test.qualified_name
                })
                .map(|symbol| ((test.path.as_str(), test.qualified_name.as_str()), symbol))
        })
        .collect();

    let mut edges = Vec::new();

    // defines: file -> symbol
    for symbol in &symbols {
        edges.push(Edge::new(
            NodeRef::file(&symbol.path),
            RelationKind::Defines,
            NodeRef::symbol(symbol.symbol_id.clone()),
        ));
    }
    // contains: parent symbol -> child symbol
    for symbol in &symbols {
        if let Some(parent) = &symbol.parent {
            edges.push(Edge::new(
                NodeRef::symbol(parent.clone()),
                RelationKind::Contains,
                NodeRef::symbol(symbol.symbol_id.clone()),
            ));
        }
    }

    // packages: contains files, depends_on dependencies
    let package_names: BTreeSet<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    for package in &packages {
        for file in &files {
            if package_contains(package, &file.path) {
                edges.push(Edge::new(
                    NodeRef::package(&package.name),
                    RelationKind::Contains,
                    NodeRef::file(&file.path),
                ));
            }
        }
        for dependency in &package.dependencies {
            let target = if package_names.contains(dependency.as_str()) {
                NodeRef::package(dependency.clone())
            } else {
                NodeRef::external(dependency.clone())
            };
            edges.push(Edge::new(
                NodeRef::package(&package.name),
                RelationKind::DependsOn,
                target,
            ));
        }
    }

    // module declarations: file -> file
    for fact in facts {
        for declaration in &fact.module_decls {
            if let Some(target) =
                resolve_module_decl(&fact.file.path, &declaration.name, &file_paths)
            {
                edges.push(Edge::new(
                    NodeRef::file(&fact.file.path),
                    RelationKind::Contains,
                    NodeRef::file(target),
                ));
            }
        }
    }

    // imports: file -> resolved file or external target
    let mut resolved_imports: Vec<ImportRecord> = Vec::new();
    for fact in facts {
        for import in &fact.imports {
            let resolved = resolve_import(&import.target, &fact.file.path, &file_paths, &packages);
            let target = match &resolved {
                Some(path) => NodeRef::file(path),
                None => NodeRef::external(&import.target),
            };
            edges.push(Edge::new(
                NodeRef::file(&fact.file.path),
                RelationKind::Imports,
                target,
            ));
            resolved_imports.push(ImportRecord {
                resolved,
                ..import.clone()
            });
        }
    }

    // implements: type -> trait
    for fact in facts {
        for mention in &fact.impls {
            let Some(trait_name) = &mention.trait_name else {
                continue;
            };
            let from = unique_symbol(&symbols_by_name, &mention.type_name, TYPE_KINDS)
                .map(|symbol| NodeRef::symbol(symbol.symbol_id.clone()))
                .unwrap_or_else(|| NodeRef::external(&mention.type_name));
            let to = unique_symbol(&symbols_by_name, trait_name, &[SymbolKind::Trait])
                .map(|symbol| NodeRef::symbol(symbol.symbol_id.clone()))
                .unwrap_or_else(|| NodeRef::external(trait_name));
            edges.push(Edge::new(from, RelationKind::Implements, to));
        }
    }

    // calls: caller symbol -> callee symbol
    for fact in facts {
        for call in &fact.calls {
            let Some(caller) = symbols_by_id.get(call.caller.as_str()) else {
                continue;
            };
            if let Some(target) = resolve_name(
                &call.callee,
                &fact.file.path,
                &symbols_by_file,
                &symbols_by_name,
                FUNCTION_KINDS,
            ) {
                edges.push(Edge::new(
                    NodeRef::symbol(caller.symbol_id.clone()),
                    RelationKind::Calls,
                    NodeRef::symbol(target.symbol_id.clone()),
                ));
            }
        }
    }

    // references: referring symbol -> target symbol
    for fact in facts {
        for reference in &fact.references {
            let Some(from) = symbols_by_id.get(reference.from.as_str()) else {
                continue;
            };
            if let Some(target) = resolve_name(
                &reference.target,
                &fact.file.path,
                &symbols_by_file,
                &symbols_by_name,
                REFERENCE_KINDS,
            ) {
                edges.push(Edge::new(
                    NodeRef::symbol(from.symbol_id.clone()),
                    RelationKind::References,
                    NodeRef::symbol(target.symbol_id.clone()),
                ));
            }
        }
    }

    // tested_by: tested symbol -> test symbol (calls the test makes)
    for fact in facts {
        for test in &fact.tests {
            let Some(test_symbol) =
                test_symbols.get(&(test.path.as_str(), test.qualified_name.as_str()))
            else {
                continue;
            };
            for call in &fact.calls {
                if call.caller.as_str() != test_symbol.symbol_id.as_str() {
                    continue;
                }
                if let Some(target) = resolve_name(
                    &call.callee,
                    &fact.file.path,
                    &symbols_by_file,
                    &symbols_by_name,
                    FUNCTION_KINDS,
                ) {
                    edges.push(Edge::new(
                        NodeRef::symbol(target.symbol_id.clone()),
                        RelationKind::TestedBy,
                        NodeRef::symbol(test_symbol.symbol_id.clone()),
                    ));
                }
            }
        }
    }

    IndexSnapshot::new(SnapshotParts {
        files,
        symbols,
        imports: resolved_imports,
        tests,
        configs,
        documentation,
        packages,
        edges,
    })
}

fn group_by_name(symbols: &[SymbolRecord]) -> BTreeMap<&str, Vec<&SymbolRecord>> {
    let mut grouped: BTreeMap<&str, Vec<&SymbolRecord>> = BTreeMap::new();
    for symbol in symbols {
        grouped
            .entry(symbol.name.as_str())
            .or_default()
            .push(symbol);
    }
    grouped
}

fn group_by_file(symbols: &[SymbolRecord]) -> BTreeMap<&str, Vec<&SymbolRecord>> {
    let mut grouped: BTreeMap<&str, Vec<&SymbolRecord>> = BTreeMap::new();
    for symbol in symbols {
        grouped
            .entry(symbol.path.as_str())
            .or_default()
            .push(symbol);
    }
    grouped
}

fn unique_symbol<'a>(
    by_name: &'a BTreeMap<&'a str, Vec<&'a SymbolRecord>>,
    name: &str,
    kinds: &[SymbolKind],
) -> Option<&'a SymbolRecord> {
    let candidates: Vec<&SymbolRecord> = by_name
        .get(name)
        .into_iter()
        .flatten()
        .copied()
        .filter(|symbol| kinds.contains(&symbol.kind))
        .collect();
    match candidates.as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

fn resolve_name<'a>(
    name: &str,
    path: &str,
    by_file: &'a BTreeMap<&'a str, Vec<&'a SymbolRecord>>,
    by_name: &'a BTreeMap<&'a str, Vec<&'a SymbolRecord>>,
    kinds: &[SymbolKind],
) -> Option<&'a SymbolRecord> {
    let local: Vec<&SymbolRecord> = by_file
        .get(path)
        .into_iter()
        .flatten()
        .copied()
        .filter(|symbol| symbol.name == name && kinds.contains(&symbol.kind))
        .collect();
    if let [only] = local.as_slice() {
        return Some(only);
    }
    unique_symbol(by_name, name, kinds)
}

fn package_contains(package: &PackageRecord, path: &str) -> bool {
    if package.root.is_empty() {
        return true;
    }
    path == package.root || path.starts_with(&format!("{}/", package.root))
}

fn resolve_module_decl(path: &str, name: &str, files: &BTreeSet<&str>) -> Option<String> {
    let base = module_base(path);
    let candidates = if base.is_empty() {
        vec![format!("{name}.rs"), format!("{name}/mod.rs")]
    } else {
        vec![format!("{base}/{name}.rs"), format!("{base}/{name}/mod.rs")]
    };
    candidates
        .into_iter()
        .find(|candidate| files.contains(candidate.as_str()))
}

fn module_base(path: &str) -> String {
    let (directory, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    if matches!(stem, "lib" | "main" | "mod") {
        directory.to_string()
    } else if directory.is_empty() {
        stem.to_string()
    } else {
        format!("{directory}/{stem}")
    }
}

fn resolve_import(
    target: &str,
    importer: &str,
    files: &BTreeSet<&str>,
    packages: &[PackageRecord],
) -> Option<String> {
    if language::language_for_path(importer) == Some(Language::Python) {
        return resolve_python_import(target, importer, files, packages);
    }
    let target = target.split(" as ").next().unwrap_or(target).trim();
    if target.is_empty() || target.contains('{') || target.contains('*') {
        return None;
    }
    let segments: Vec<&str> = target
        .split("::")
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() {
        return None;
    }
    let (package, source_root) = package_for(importer, packages, files)?;
    let mut stack = module_segments(importer, &source_root);
    let rest: &[&str] = match segments[0] {
        "crate" => {
            stack.clear();
            &segments[1..]
        }
        "self" => &segments[1..],
        "super" => {
            let mut index = 0;
            while index < segments.len() && segments[index] == "super" {
                stack.pop();
                index += 1;
            }
            &segments[index..]
        }
        first if first == package.name => {
            stack.clear();
            &segments[1..]
        }
        _ => return None,
    };
    if rest.is_empty() {
        return None;
    }
    let mut combined: Vec<&str> = stack.iter().map(String::as_str).collect();
    combined.extend(rest.iter().copied());
    for take in (1..=combined.len()).rev() {
        let joined = combined[..take].join("/");
        let candidate = if source_root.is_empty() {
            joined
        } else {
            format!("{source_root}/{joined}")
        };
        let module = format!("{candidate}.rs");
        if files.contains(module.as_str()) {
            return Some(module);
        }
        let directory_module = format!("{candidate}/mod.rs");
        if files.contains(directory_module.as_str()) {
            return Some(directory_module);
        }
    }
    None
}

/// Python import resolution (P20.6): dotted modules, relative imports and
/// `__init__.py` packages. Like the Rust path it is conservative — a target is
/// resolved only when exactly one candidate file exists across the considered
/// roots.
fn resolve_python_import(
    target: &str,
    importer: &str,
    files: &BTreeSet<&str>,
    packages: &[PackageRecord],
) -> Option<String> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }
    let dots = target
        .chars()
        .take_while(|character| *character == '.')
        .count();
    let remainder = &target[dots..];
    let segments: Vec<&str> = remainder
        .split('.')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect();

    if dots > 0 {
        // One dot is the importer's package (its directory); every extra dot
        // climbs one directory.
        let (directory, _file) = importer.rsplit_once('/').unwrap_or(("", importer));
        let mut base: Vec<&str> = if directory.is_empty() {
            Vec::new()
        } else {
            directory.split('/').collect()
        };
        for _ in 1..dots {
            base.pop();
        }
        let joined = base.join("/");
        return probe_python_module(&joined, &segments, files);
    }

    let mut roots: Vec<String> = vec![String::new()];
    for package in packages {
        if package_contains(package, importer) {
            roots.push(package.root.clone());
            if package.root.is_empty() {
                roots.push("src".to_string());
            } else {
                roots.push(format!("{}/src", package.root));
            }
        }
    }
    if !roots.iter().any(|root| root == "src") {
        roots.push("src".to_string());
    }
    let mut found: Option<String> = None;
    for root in &roots {
        let joined = if root.is_empty() {
            segments.join("/")
        } else {
            format!("{root}/{}", segments.join("/"))
        };
        if let Some(candidate) = probe_python_module(&joined, &[], files) {
            if found.as_deref().is_some_and(|known| known != candidate) {
                // The same module name exists under several roots: ambiguous.
                return None;
            }
            found = Some(candidate);
        }
    }
    found
}

/// A dotted module path probes `<base>.py` then `<base>/__init__.py`; with no
/// segments (`from . import x`) the package `__init__.py` is the target.
fn probe_python_module(base: &str, segments: &[&str], files: &BTreeSet<&str>) -> Option<String> {
    if base.is_empty() && segments.is_empty() {
        return None;
    }
    let module = if segments.is_empty() {
        base.to_string()
    } else if base.is_empty() {
        segments.join("/")
    } else {
        format!("{base}/{}", segments.join("/"))
    };
    let file = format!("{module}.py");
    if files.contains(file.as_str()) {
        return Some(file);
    }
    let package = format!("{module}/__init__.py");
    if files.contains(package.as_str()) {
        return Some(package);
    }
    None
}

fn package_for<'a>(
    importer: &str,
    packages: &'a [PackageRecord],
    files: &BTreeSet<&str>,
) -> Option<(&'a PackageRecord, String)> {
    let package = packages
        .iter()
        .filter(|package| package_contains(package, importer))
        .max_by_key(|package| package.root.len())?;
    Some((package, source_root(package, files)))
}

fn source_root(package: &PackageRecord, files: &BTreeSet<&str>) -> String {
    let source = if package.root.is_empty() {
        "src".to_string()
    } else {
        format!("{}/src", package.root)
    };
    if files
        .iter()
        .any(|file| file.starts_with(&format!("{source}/")))
    {
        source
    } else {
        package.root.clone()
    }
}

fn module_segments(importer: &str, source_root: &str) -> Vec<String> {
    let relative = if source_root.is_empty() {
        importer
    } else {
        importer
            .strip_prefix(&format!("{source_root}/"))
            .unwrap_or(importer)
    };
    let stem = relative.strip_suffix(".rs").unwrap_or(relative);
    let mut parts: Vec<String> = stem
        .split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();
    if matches!(
        parts.last().map(String::as_str),
        Some("mod") | Some("lib") | Some("main")
    ) {
        parts.pop();
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_code_intelligence::{ContentHash, FactOrigin, FileRecord, Language, ParseStatus};

    fn fact(path: &str, imports: Vec<(&str, Option<&str>)>) -> FileFacts {
        FileFacts {
            file: FileRecord {
                path: path.to_string(),
                language: Some(Language::Rust),
                content_hash: ContentHash::new("h").unwrap(),
                size: 1,
                modified_fingerprint: String::new(),
                parse_status: ParseStatus::Parsed,
                origin: FactOrigin::Source,
            },
            symbols: Vec::new(),
            imports: imports
                .into_iter()
                .map(|(target, _)| ImportRecord {
                    path: path.to_string(),
                    target: target.to_string(),
                    resolved: None,
                    line: 1,
                })
                .collect(),
            tests: Vec::new(),
            module_decls: Vec::new(),
            calls: Vec::new(),
            references: Vec::new(),
            impls: Vec::new(),
            config: None,
            documentation: None,
            package: None,
        }
    }

    #[test]
    fn crate_relative_imports_resolve_to_files() {
        let files: BTreeSet<&str> = ["crate/src/lib.rs", "crate/src/a.rs", "crate/src/a/b.rs"]
            .into_iter()
            .collect();
        let packages = vec![PackageRecord {
            name: "crate-x".to_string(),
            manifest_path: "crate/Cargo.toml".to_string(),
            root: "crate".to_string(),
            dependencies: Vec::new(),
        }];
        assert_eq!(
            resolve_import("crate::a::b", "crate/src/lib.rs", &files, &packages).as_deref(),
            Some("crate/src/a/b.rs")
        );
        assert_eq!(
            resolve_import("crate::a::Widget", "crate/src/lib.rs", &files, &packages).as_deref(),
            Some("crate/src/a.rs")
        );
        assert_eq!(
            resolve_import(
                "std::collections::HashMap",
                "crate/src/lib.rs",
                &files,
                &packages
            ),
            None
        );
    }

    #[test]
    fn module_declarations_resolve_to_sibling_files() {
        let files: BTreeSet<&str> = ["src/lib.rs", "src/a.rs", "src/a/mod.rs", "src/a/b.rs"]
            .into_iter()
            .collect();
        assert_eq!(
            resolve_module_decl("src/lib.rs", "a", &files).as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(
            resolve_module_decl("src/a.rs", "b", &files).as_deref(),
            Some("src/a/b.rs")
        );
    }

    #[test]
    fn snapshot_resolution_orders_are_deterministic() {
        let first = resolve_snapshot(&[fact("src/a.rs", vec![("crate::b", None)])]);
        let second = resolve_snapshot(&[fact("src/a.rs", vec![("crate::b", None)])]);
        assert_eq!(first, second);
    }
}
