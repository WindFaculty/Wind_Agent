//! Call targets proven by a type checker (rust-analyzer SCIP export).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Definition position in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub path: String,
    /// 1-based line of the definition's name.
    pub line: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticFile {
    /// Hash of the content the type checker saw.
    pub content_hash: String,
    /// `(line, column)` of a name token, as in `CallFacts`, to its definition.
    /// `None` proves that the target lives outside the workspace.
    pub targets: HashMap<(u32, u32), Option<Target>>,
}

/// Per-file results by workspace-relative path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticIndex {
    pub files: HashMap<String, SemanticFile>,
}
