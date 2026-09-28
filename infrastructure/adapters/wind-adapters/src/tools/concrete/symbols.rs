//! P20.1 symbol intelligence tools. They never parse the repository: every
//! answer comes from the Code Intelligence index snapshot, so results are
//! deterministic and carry provenance (path, line range, kind, signature).
//!
//! Definitions, references, the call graph, dependency paths and test mapping
//! all use the conservative L1/L2 facts: unresolved or ambiguous names are
//! reported as empty/unknown instead of being guessed.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::PATH_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use wind_code_intelligence::{
    language::normalize_path, CodeIndex, NodeRef, SymbolKind, SymbolRecord,
};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;
const DEFAULT_RESULTS: usize = 20;
const MAX_RESULTS: usize = 100;
const MAX_LIST_RESULTS: usize = 200;

/// Shared descriptor shape for index-backed read-only tools.
fn query_definition(
    tool_id: &str,
    description: &str,
    input: Value,
    output: Value,
) -> ToolDefinition {
    ToolDefinition {
        tool_id: tool_id.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema: input,
        output_schema: output,
        side_effect_class: SideEffectClass::ReadOnly,
        spawns_process: false,
        required_capabilities: vec!["fs.read".to_string()],
        default_policy_class: PolicyClass::Allow,
        timeout: ToolTimeoutPolicy::new(30_000, 120_000),
        output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
    }
}

/// One symbol as the model sees it: identity plus provenance.
pub(crate) fn symbol_json(symbol: &SymbolRecord) -> Value {
    json!({
        "name": symbol.name,
        "qualified_name": symbol.qualified_name,
        "kind": symbol.kind.as_str(),
        "path": symbol.path,
        "line_start": symbol.line_range.start,
        "line_end": symbol.line_range.end,
        "signature": symbol.signature,
        "visibility": symbol.visibility.as_str(),
    })
}

fn string_argument(arguments: &Value, field: &str) -> Result<String, ToolError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| ToolError::InvalidArguments(format!("missing {field}")))
}

fn optional_string(arguments: &Value, field: &str) -> Option<String> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn limit_argument(arguments: &Value, default: usize, max: usize) -> usize {
    arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(default)
        .clamp(1, max)
}

/// Resolve one query to a single symbol, preferring an exact path match.
pub(crate) fn is_control_path(path: &str) -> bool {
    normalize_path(path)
        .split('/')
        .any(|part| matches!(part, ".wind" | ".windagent" | "config"))
}

pub(crate) fn resolve_symbol<'a>(
    index: &'a CodeIndex,
    query: &str,
    path: Option<&str>,
) -> Option<&'a SymbolRecord> {
    let query = query.trim();
    let normalized = path.map(normalize_path);
    index.definition(query).into_iter().find(|symbol| {
        !is_control_path(&symbol.path)
            && match &normalized {
                Some(path) => &symbol.path == path,
                None => true,
            }
    })
}

fn symbol_not_found(query: &str) -> ToolOutcome {
    ToolOutcome::new(
        json!({
            "ok": false,
            "error": "symbol resolution failed",
            "reason": format!("no indexed definition matches {query:?}"),
        }),
        format!("no definition for {query:?}"),
        EffectStatus::NotApplied,
    )
}

// ---------------------------------------------------------------------------
// find_symbol
// ---------------------------------------------------------------------------

pub struct FindSymbol;

impl Tool for FindSymbol {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "find_symbol",
                "Ranked symbol lookup over the code intelligence index (exact, \
                 qualified, prefix then substring matches).",
                object_schema(
                    json!({
                        "query": {"type": "string", "minLength": 1},
                        "kind": {"type": "string"},
                        "path": {"type": "string", "description": PATH_HINT},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                    }),
                    &["query"],
                ),
                object_schema(
                    json!({
                        "symbols": {"type": "array"},
                        "total": {"type": "integer"}
                    }),
                    &["symbols", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let query = string_argument(ctx.arguments(), "query")?;
        let kind =
            optional_string(ctx.arguments(), "kind").and_then(|kind| SymbolKind::parse(&kind));
        let path = ctx
            .arguments()
            .get("path")
            .and_then(Value::as_str)
            .map(normalize_path);
        let limit = limit_argument(ctx.arguments(), DEFAULT_RESULTS, MAX_RESULTS);
        let index = ctx.intelligence_index()?;
        let symbols: Vec<Value> = index
            .definition(&query)
            .into_iter()
            .filter(|symbol| !is_control_path(&symbol.path))
            .filter(|symbol| kind.is_none_or(|kind| symbol.kind == kind))
            .filter(|symbol| path.as_deref().is_none_or(|path| symbol.path == path))
            .take(limit)
            .map(symbol_json)
            .collect();
        let total = symbols.len();
        Ok(ToolOutcome::new(
            json!({"symbols": symbols, "total": total}),
            format!("find_symbol {query:?}: {total} match(es)"),
            EffectStatus::NotApplied,
        ))
    }
}

// ---------------------------------------------------------------------------
// find_definition
// ---------------------------------------------------------------------------

pub struct FindDefinition;

impl Tool for FindDefinition {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "find_definition",
                "Resolve a symbol name to its definition. `exact` is true for an \
                 exact name/qualified-name match; ranked fallbacks are marked false.",
                object_schema(
                    json!({
                        "name": {"type": "string", "minLength": 1},
                        "path": {"type": "string", "description": PATH_HINT},
                        "kinds": {"type": "array", "items": {"type": "string"}},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                    }),
                    &["name"],
                ),
                object_schema(
                    json!({
                        "definitions": {"type": "array"},
                        "resolved": {"type": "boolean"}
                    }),
                    &["definitions", "resolved"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let name = string_argument(ctx.arguments(), "name")?;
        let path = ctx
            .arguments()
            .get("path")
            .and_then(Value::as_str)
            .map(normalize_path);
        let kinds: Vec<SymbolKind> = ctx
            .arguments()
            .get("kinds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(SymbolKind::parse)
                    .collect()
            })
            .unwrap_or_default();
        let limit = limit_argument(ctx.arguments(), DEFAULT_RESULTS, MAX_RESULTS);
        let index = ctx.intelligence_index()?;
        let mut definitions: Vec<Value> = index
            .definition(&name)
            .into_iter()
            .filter(|symbol| !is_control_path(&symbol.path))
            .filter(|symbol| path.as_deref().is_none_or(|path| symbol.path == path))
            .filter(|symbol| kinds.is_empty() || kinds.contains(&symbol.kind))
            .take(limit)
            .map(|symbol| {
                let exact = symbol.name == name || symbol.qualified_name == name;
                let mut value = symbol_json(symbol);
                value["exact"] = json!(exact);
                value
            })
            .collect();
        definitions.sort_by_key(|value| !value["exact"].as_bool().unwrap_or(false));
        let resolved = definitions
            .first()
            .and_then(|value| value["exact"].as_bool())
            .unwrap_or(false);
        Ok(ToolOutcome::new(
            json!({"definitions": definitions, "resolved": resolved}),
            format!("find_definition {name:?}: resolved={resolved}"),
            EffectStatus::NotApplied,
        ))
    }
}

// ---------------------------------------------------------------------------
// find_references
// ---------------------------------------------------------------------------

pub struct FindReferences;

impl Tool for FindReferences {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "find_references",
                "Symbols that reference the named definition (L2 references edges).",
                object_schema(
                    json!({
                        "name": {"type": "string", "minLength": 1},
                        "path": {"type": "string", "description": PATH_HINT}
                    }),
                    &["name"],
                ),
                object_schema(
                    json!({
                        "target": {"type": "object"},
                        "references": {"type": "array"},
                        "total": {"type": "integer"}
                    }),
                    &["target", "references", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let name = string_argument(ctx.arguments(), "name")?;
        let path = optional_string(ctx.arguments(), "path");
        let index = ctx.intelligence_index()?;
        let Some(target) = resolve_symbol(&index, &name, path.as_deref()) else {
            return Ok(symbol_not_found(&name));
        };
        let node = NodeRef::symbol(target.symbol_id.clone());
        let references: Vec<Value> = index
            .references(&node)
            .iter()
            .filter_map(|node| node.as_symbol())
            .filter_map(|id| index.snapshot().symbol(id))
            .take(MAX_LIST_RESULTS)
            .map(|symbol| {
                let mut value = symbol_json(symbol);
                value["relation"] = json!("references");
                value
            })
            .collect();
        Ok(ToolOutcome::new(
            json!({
                "target": symbol_json(target),
                "references": references,
                "total": references.len(),
            }),
            format!(
                "references to {}: {}",
                target.qualified_name,
                references.len()
            ),
            EffectStatus::NotApplied,
        ))
    }
}

// ---------------------------------------------------------------------------
// callers / callees
// ---------------------------------------------------------------------------

pub struct Callers;

impl Tool for Callers {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "callers",
                "Symbols that call the named function (L2 calls edges), including tests.",
                object_schema(
                    json!({
                        "name": {"type": "string", "minLength": 1},
                        "path": {"type": "string", "description": PATH_HINT}
                    }),
                    &["name"],
                ),
                object_schema(
                    json!({
                        "target": {"type": "object"},
                        "callers": {"type": "array"},
                        "total": {"type": "integer"}
                    }),
                    &["target", "callers", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let name = string_argument(ctx.arguments(), "name")?;
        let path = optional_string(ctx.arguments(), "path");
        let index = ctx.intelligence_index()?;
        let Some(target) = resolve_symbol(&index, &name, path.as_deref()) else {
            return Ok(symbol_not_found(&name));
        };
        let callers: Vec<Value> = index
            .callers(&target.symbol_id)
            .iter()
            .take(MAX_LIST_RESULTS)
            .map(|symbol| {
                let mut value = symbol_json(symbol);
                value["relation"] = json!("calls");
                value
            })
            .collect();
        Ok(ToolOutcome::new(
            json!({
                "target": symbol_json(target),
                "callers": callers,
                "total": callers.len(),
            }),
            format!("callers of {}: {}", target.qualified_name, callers.len()),
            EffectStatus::NotApplied,
        ))
    }
}

pub struct Callees;

impl Tool for Callees {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "callees",
                "Functions the named symbol calls (L2 calls edges).",
                object_schema(
                    json!({
                        "name": {"type": "string", "minLength": 1},
                        "path": {"type": "string", "description": PATH_HINT}
                    }),
                    &["name"],
                ),
                object_schema(
                    json!({
                        "target": {"type": "object"},
                        "callees": {"type": "array"},
                        "total": {"type": "integer"}
                    }),
                    &["target", "callees", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let name = string_argument(ctx.arguments(), "name")?;
        let path = optional_string(ctx.arguments(), "path");
        let index = ctx.intelligence_index()?;
        let Some(target) = resolve_symbol(&index, &name, path.as_deref()) else {
            return Ok(symbol_not_found(&name));
        };
        let callees: Vec<Value> = index
            .callees(&target.symbol_id)
            .iter()
            .take(MAX_LIST_RESULTS)
            .map(|symbol| {
                let mut value = symbol_json(symbol);
                value["relation"] = json!("calls");
                value
            })
            .collect();
        Ok(ToolOutcome::new(
            json!({
                "target": symbol_json(target),
                "callees": callees,
                "total": callees.len(),
            }),
            format!("callees of {}: {}", target.qualified_name, callees.len()),
            EffectStatus::NotApplied,
        ))
    }
}

// ---------------------------------------------------------------------------
// dependency_path
// ---------------------------------------------------------------------------

pub struct DependencyPath;

impl Tool for DependencyPath {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "dependency_path",
                "Deterministic shortest dependency path between two files, symbols \
                 or packages (contains/imports/implements/references/calls/tested_by/depends_on).",
                object_schema(
                    json!({
                        "from": {"type": "string", "minLength": 1},
                        "to": {"type": "string", "minLength": 1},
                        "max_depth": {"type": "integer", "minimum": 1, "maximum": 12}
                    }),
                    &["from", "to"],
                ),
                object_schema(
                    json!({
                        "found": {"type": "boolean"},
                        "path": {"type": "array"}
                    }),
                    &["found", "path"],
                ),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let from = string_argument(ctx.arguments(), "from")?;
        let to = string_argument(ctx.arguments(), "to")?;
        let max_depth = ctx
            .arguments()
            .get("max_depth")
            .and_then(Value::as_u64)
            .unwrap_or(6)
            .clamp(1, 12) as u32;
        let index = ctx.intelligence_index()?;
        let (Some(from_node), Some(to_node)) =
            (resolve_node(&index, &from), resolve_node(&index, &to))
        else {
            return Ok(ToolOutcome::new(
                json!({"found": false, "path": []}),
                format!("no dependency path {from:?} -> {to:?} (endpoint unresolved)"),
                EffectStatus::NotApplied,
            ));
        };
        let path = index
            .dependency_path(&from_node, &to_node, max_depth)
            .map(|nodes| {
                nodes
                    .iter()
                    .map(|node| json!({"kind": node_kind(node), "key": node.key()}))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let found = !path.is_empty();
        Ok(ToolOutcome::new(
            json!({"found": found, "path": path}),
            format!(
                "dependency path {from:?} -> {to:?}: {}",
                if found { "found" } else { "not found" }
            ),
            EffectStatus::NotApplied,
        ))
    }
}

/// A file path, symbol definition or package name as a graph endpoint.
fn resolve_node(index: &CodeIndex, reference: &str) -> Option<NodeRef> {
    let normalized = normalize_path(reference);
    if index.snapshot().file(&normalized).is_some() {
        return Some(NodeRef::file(normalized));
    }
    if index
        .snapshot()
        .packages()
        .iter()
        .any(|package| package.name == reference)
    {
        return Some(NodeRef::package(reference));
    }
    resolve_symbol(index, reference, None).map(|symbol| NodeRef::symbol(symbol.symbol_id.clone()))
}

fn node_kind(node: &NodeRef) -> &'static str {
    match node {
        NodeRef::File(_) => "file",
        NodeRef::Symbol(_) => "symbol",
        NodeRef::Package(_) => "package",
        NodeRef::External(_) => "external",
    }
}

// ---------------------------------------------------------------------------
// find_tests
// ---------------------------------------------------------------------------

pub struct FindTests;

impl Tool for FindTests {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            query_definition(
                "find_tests",
                "Tests mapped to a symbol or file: L2 tested_by edges first, then a \
                 deterministic path/name heuristic fallback.",
                object_schema(
                    json!({
                        "name": {"type": "string"},
                        "path": {"type": "string", "description": PATH_HINT}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "tests": {"type": "array"},
                        "via": {"type": "string"},
                        "total": {"type": "integer"}
                    }),
                    &["tests", "via", "total"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        optional_string(arguments, "path").into_iter().collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let name = optional_string(ctx.arguments(), "name");
        let path = optional_string(ctx.arguments(), "path");
        if name.is_none() && path.is_none() {
            return Err(ToolError::InvalidArguments(
                "find_tests requires name or path".to_string(),
            ));
        }
        let index = ctx.intelligence_index()?;

        let mut tests: Vec<Value> = Vec::new();
        if let Some(name) = &name {
            if let Some(symbol) = resolve_symbol(&index, name, path.as_deref()) {
                let node = NodeRef::symbol(symbol.symbol_id.clone());
                tests = index
                    .tests_for(&node)
                    .iter()
                    .take(MAX_LIST_RESULTS)
                    .map(|test| {
                        json!({
                            "path": test.path,
                            "name": test.name,
                            "qualified_name": test.qualified_name,
                            "line": test.line_range.start,
                            "via": "tested_by",
                        })
                    })
                    .collect();
            }
        }
        let via = if !tests.is_empty() {
            "tested_by"
        } else {
            let target_path = path.clone().or_else(|| {
                name.as_deref()
                    .and_then(|name| resolve_symbol(&index, name, None))
                    .map(|symbol| symbol.path.clone())
            });
            if let Some(target_path) = target_path {
                tests = heuristic_tests(&index, &target_path);
            }
            "heuristic"
        };
        let total = tests.len();
        Ok(ToolOutcome::new(
            json!({"tests": tests, "via": via, "total": total}),
            format!("find_tests: {total} test(s) via {via}"),
            EffectStatus::NotApplied,
        ))
    }
}

/// Path/name heuristic: test files whose stem mirrors the target stem
/// (`src/alpha.rs` -> `tests/alpha.rs`, `calc/core.py` -> `tests/test_core.py`).
fn heuristic_tests(index: &CodeIndex, target_path: &str) -> Vec<Value> {
    let file = target_path.rsplit('/').next().unwrap_or(target_path);
    let stem = file.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(file);
    if stem.is_empty() || matches!(stem, "lib" | "main" | "mod" | "__init__") {
        return Vec::new();
    }
    let lower = stem.to_ascii_lowercase();
    index
        .snapshot()
        .tests()
        .iter()
        .filter(|test| !test.path.starts_with(target_path))
        .filter(|test| {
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
            candidate_stem == lower
                || candidate_stem == format!("test_{lower}")
                || candidate_stem == format!("{lower}_test")
                || candidate_stem == format!("{lower}_tests")
        })
        .take(MAX_LIST_RESULTS)
        .map(|test| {
            json!({
                "path": test.path,
                "name": test.name,
                "qualified_name": test.qualified_name,
                "line": test.line,
                "via": "path_heuristic",
            })
        })
        .collect()
}
