//! Shared DTOs for model/tool boundaries (protocol-v1 §7, §8).
//!
//! These are the *typed* counterparts of the schemas consumed by the model
//! gateway and tool executor ports. They never carry credentials.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_domain::{ArtifactId, Capability, RuntimeError, ToolCallId, TurnId, WorkspaceId};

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
pub struct ModelRef {
    pub id: String,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelBudget {
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub max_cost_usd: Option<f64>,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequest {
    pub request_id: String,
    pub model: ModelRef,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub tool_schemas: Vec<ToolSchema>,
    #[serde(default)]
    pub budget: Option<ModelBudget>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default)]
    pub provider_options: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ModelUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelResult {
    pub finish_reason: FinishReason,
    #[serde(default)]
    pub output_blocks: Vec<ContentBlock>,
    #[serde(default)]
    pub usage: ModelUsage,
    pub provider: String,
    #[serde(default)]
    pub stream_committed: bool,
    #[serde(default)]
    pub error: Option<RuntimeError>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcome {
    Succeeded,
    Failed,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EffectStatus {
    Committed,
    NotApplied,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOutput {
    pub summary: String,
    #[serde(default)]
    pub artifact_refs: Vec<ArtifactId>,
    /// Bounded normalized tool output (details for the model and for
    /// deterministic verification). Never carries credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEvidence {
    pub kind: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    pub tool_call_id: ToolCallId,
    pub attempt_id: String,
    pub execution_outcome: ExecutionOutcome,
    pub effect_status: EffectStatus,
    pub output: ToolOutput,
    #[serde(default)]
    pub evidence: Vec<ToolEvidence>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
}
