use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::SafeU64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TreeEntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FsTreeEntry {
    pub path: String,
    pub kind: TreeEntryKind,
    pub is_secret: bool,
    /// Matched by .gitignore/.ignore rules or hidden; shown dimmed in the tree.
    pub is_ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FsSearchMatch {
    pub path: String,
    pub line: SafeU64,
    pub preview: String,
}
