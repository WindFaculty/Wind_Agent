//! Builtin tools (G04-03, G04-07, G04-08, P20).

pub mod batch;
pub mod delegate;
pub mod git;
pub mod mutate;
pub mod process_tools;
pub mod query;
pub mod read;
pub mod read_symbol;
pub mod symbols;
pub mod verify;
pub mod verify_targeted;

use crate::tools::registry::Tool;
use serde_json::{json, Value};
use std::sync::Arc;

/// Shared JSON-schema constructor for object arguments.
pub(crate) fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// The sentence every path-taking tool shows the model.
///
/// The absolute path is the spelling a model reaches for first: the workspace
/// root is in its prompt and tool results quote absolute paths back at it. The
/// resolver only accepts relative ones, so the schema names the right spelling
/// rather than leaving the model to discover the rule from a denial.
pub(crate) const PATH_HINT: &str = "Path relative to the workspace root, e.g. \"src/main.rs\".";

/// `PATH_HINT` for a directory argument that defaults to the workspace root.
pub(crate) const DIRECTORY_HINT: &str =
    "Directory relative to the workspace root, e.g. \"src\". Defaults to the workspace root.";

/// All builtin tools.
///
/// `delegate` is appended from its own depth-gated roster rather than listed
/// here: the top-level agent gets it, an agent at or over the delegation cap
/// gets nothing, and an unregistered tool is neither dispatchable nor visible to
/// the model.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(read::ReadFile),
        Arc::new(read::SearchFiles),
        Arc::new(batch::ReadFiles),
        Arc::new(mutate::WriteFile),
        Arc::new(mutate::EditFile),
        Arc::new(mutate::ApplyPatch),
        Arc::new(mutate::PreviewPatch),
        Arc::new(process_tools::Exec),
        Arc::new(process_tools::Stdin),
        Arc::new(process_tools::ProcessStatus),
        Arc::new(git::GitStatus),
        Arc::new(git::GitDiff),
        Arc::new(query::RepositoryTree),
        Arc::new(query::GrepText),
        Arc::new(symbols::FindSymbol),
        Arc::new(symbols::FindDefinition),
        Arc::new(symbols::FindReferences),
        Arc::new(symbols::Callers),
        Arc::new(symbols::Callees),
        Arc::new(symbols::DependencyPath),
        Arc::new(symbols::FindTests),
        Arc::new(read_symbol::ReadSymbol),
        Arc::new(verify::Diagnostics),
        Arc::new(verify::FormatChanged),
        Arc::new(verify::CompileTarget),
        Arc::new(verify::LintChanged),
        Arc::new(verify_targeted::RunTargetedTests),
        Arc::new(verify_targeted::VerifyDiff),
    ];
    tools.extend(delegate::roster(delegate::ROOT_DEPTH));
    tools
}
