//! Shared DTOs for model/tool boundaries (protocol-v1 §7, §8).
//!
//! These are the *typed* counterparts of the schemas consumed by the model
//! gateway and tool executor ports. They never carry credentials.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_domain::{Capability, RuntimeError};

/// Message vocabulary and tool schemas are owned by the model capability
/// (P05: moved to `wind-model`; re-exported here for compatibility).
pub use wind_model::domain::{ChatMessage, ChatRole, ContentBlock, ToolSchema};
/// Tool call/result DTOs are owned by the tool capability (P06: moved to
/// `wind-tooling`; re-exported here for compatibility).
pub use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolCallScope, ToolEvidence, ToolOutput,
    ToolResult,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub id: String,
    #[serde(default)]
    pub capabilities: Vec<Capability>,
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
