//! Builtin tools (G04-03, G04-07, G04-08).

pub mod git;
pub mod mutate;
pub mod process_tools;
pub mod read;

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
        Arc::new(mutate::WriteFile),
        Arc::new(mutate::EditFile),
        Arc::new(mutate::ApplyPatch),
        Arc::new(process_tools::Exec),
        Arc::new(process_tools::Stdin),
        Arc::new(process_tools::ProcessStatus),
        Arc::new(git::GitStatus),
        Arc::new(git::GitDiff),
    ]
}
