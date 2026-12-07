//! Protocol DTOs shared by the WindAgent runtime host and UI.
//!
//! The Rust types are the single source of truth. `gen-schema` turns them into
//! `schema/protocol.schema.json`; `tools/gen-ts.ts` turns that schema into
//! `ts/protocol.ts`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Version of the generated JSON Schema/TypeScript contract.
pub const PROTOCOL_SCHEMA_VERSION: &str = "1.0.0";

/// Newtype identifier for a change set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ChangeSetId(pub String);

/// Lifecycle of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// One file touched by an applied change set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub path: String,
    pub added_lines: u64,
    pub removed_lines: u64,
    /// Renamed-from path, when the file was moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
}

/// Update pushed from the runtime host to the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionUpdate {
    AgentMessageChunk {
        text: String,
    },
    ToolCall {
        tool_call_id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolCallUpdate {
        tool_call_id: String,
        status: ToolStatus,
    },
    ChangeSetApplied {
        change_set_id: ChangeSetId,
        files: Vec<FileChange>,
    },
}

/// Ordered notification envelope for one session update.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionUpdateNotification {
    pub session_id: String,
    pub seq: u64,
    pub update: SessionUpdate,
}
