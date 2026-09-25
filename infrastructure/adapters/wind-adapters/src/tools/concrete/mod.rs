//! Builtin tools (G04-03, G04-07, G04-08, P20).

pub mod batch;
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

/// All builtin tools.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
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
    ]
}
