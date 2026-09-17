//! Model-facing message vocabulary (protocol-v1 §7, §8).
//!
//! Moved from `wind-contracts::dto` at P05: chat messages and tool schemas are
//! part of the canonical model protocol, so the model capability owns them.
//! `wind-contracts::dto` re-exports them for compatibility.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        /// Provider-supplied id, kept only as metadata.
        #[serde(default)]
        provider_call_id: Option<String>,
        tool_name: String,
        arguments: Value,
    },
    /// Result of one tool call, correlated to the assistant tool call by
    /// `tool_call_id` (the provider id when available; protocol-v1 §8 keeps
    /// the canonical id out of the provider wire format).
    ToolResult {
        tool_call_id: String,
        content: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub blocks: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}
