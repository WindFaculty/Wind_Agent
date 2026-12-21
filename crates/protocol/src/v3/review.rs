//! Review notes on ChangeSet diffs (TASK-ORCH-018).
//!
//! A note anchors a line range of one side of a ChangeSet diff with the
//! anchored line text plus up to three lines of context on each side, so the
//! host can relocate it when the diff shifts and mark it `outdated` (without
//! deleting it) when the anchored line is gone. Action RPCs deduplicate on
//! `request_id` exactly like the orchestration action RPCs.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const REVIEW_NOTE_ADD: &str = "review/note.add";
pub const REVIEW_NOTE_UPDATE: &str = "review/note.update";
pub const REVIEW_NOTE_RESOLVE: &str = "review/note.resolve";
pub const REVIEW_NOTE_DELETE: &str = "review/note.delete";
pub const REVIEW_NOTE_LIST: &str = "review/note.list";

// Mirrors `string_id!` in `common.rs` (that macro is not exported); keep the
// expansion identical so the id behaves like every other v3 id.
macro_rules! review_string_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    };
}

review_string_id!(ReviewNoteId);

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteAddParams {
    pub changeset_id: ChangeSetId,
    pub path: String,
    pub start_line: SafeU64,
    pub end_line: SafeU64,
    pub side: ReviewNoteSide,
    pub body: String,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteAddResult {
    pub note: ReviewNote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteUpdateParams {
    pub note_id: ReviewNoteId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub body: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub start_line: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub end_line: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub side: Option<ReviewNoteSide>,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteUpdateResult {
    pub note: ReviewNote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteResolveParams {
    pub note_id: ReviewNoteId,
    pub resolved: bool,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteResolveResult {
    pub note: ReviewNote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteDeleteParams {
    pub note_id: ReviewNoteId,
    pub request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteDeleteResult {
    pub note_id: ReviewNoteId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteListParams {
    pub changeset_id: ChangeSetId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewNoteListResult {
    pub notes: Vec<ReviewNote>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_note() -> ReviewNote {
        ReviewNote {
            id: ReviewNoteId::from("note_1"),
            changeset_id: ChangeSetId::from("cs_1"),
            path: "src/app.ts".to_string(),
            start_line: SafeU64::new(2),
            end_line: SafeU64::new(3),
            side: ReviewNoteSide::New,
            body: "Đổi tên biến.".to_string(),
            resolved: false,
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
            anchor: ReviewNoteAnchor {
                line_text: "const value = 1;".to_string(),
                context_before: vec!["const before = 0;".to_string()],
                context_after: vec!["const after = 2;".to_string()],
                outdated: false,
            },
        }
    }

    #[test]
    fn review_note_round_trips_and_rejects_unknown_fields() {
        let note = sample_note();
        let value = serde_json::to_value(&note).expect("serializes");
        let parsed: ReviewNote = serde_json::from_value(value.clone()).expect("deserializes");
        assert_eq!(parsed, note);
        assert_eq!(value["side"], "new");
        assert_eq!(value["id"], "note_1");

        let mut extra = value;
        extra["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ReviewNote>(extra).is_err());

        let params = ReviewNoteUpdateParams {
            note_id: ReviewNoteId::from("note_1"),
            body: Some("Mới".to_string()),
            start_line: None,
            end_line: None,
            side: None,
            request_id: "req-1".to_string(),
        };
        let value = serde_json::to_value(&params).expect("serializes");
        assert!(value.get("start_line").is_none());
        assert_eq!(value["request_id"], "req-1");
        let parsed: ReviewNoteUpdateParams = serde_json::from_value(value).expect("deserializes");
        assert_eq!(parsed, params);
    }
}
