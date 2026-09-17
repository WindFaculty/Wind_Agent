//! Canonical tool call (moved from `wind-contracts::dto` at P06).
//!
//! `tool_call_id` is never taken from the provider; the runtime creates it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{ToolCallId, TurnId, WorkspaceId};

/// Scope a canonical tool call belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallScope {
    pub workspace_id: WorkspaceId,
    pub turn_id: TurnId,
}

/// Canonical, Rust-created tool call (protocol-v1 §8). `tool_call_id` is never
/// taken from the provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanonicalToolCall {
    pub tool_call_id: ToolCallId,
    pub model_request_id: String,
    pub model_response_index: u32,
    pub tool_name: String,
    pub normalized_arguments: Value,
    pub scope: ToolCallScope,
}
