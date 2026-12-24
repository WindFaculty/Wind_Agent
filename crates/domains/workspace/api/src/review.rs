use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{ChangeSetId, ReviewNoteId, SafeU64};

/// Side of the diff a note is anchored on: `new` (post-image) or `old`
/// (pre-image).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewNoteSide {
    New,
    Old,
}

/// Line anchor used to follow the note when the diff moves. `line_text` is the
/// verbatim text of `start_line`; the context vectors hold up to three lines
/// immediately before `start_line` and after `end_line`, in file order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteAnchor {
    pub line_text: String,
    pub context_before: Vec<String>,
    pub context_after: Vec<String>,
    pub outdated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNote {
    pub id: ReviewNoteId,
    pub changeset_id: ChangeSetId,
    pub path: String,
    pub start_line: SafeU64,
    pub end_line: SafeU64,
    pub side: ReviewNoteSide,
    pub body: String,
    pub resolved: bool,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    pub anchor: ReviewNoteAnchor,
}
