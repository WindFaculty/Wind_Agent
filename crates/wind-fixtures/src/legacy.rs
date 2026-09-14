//! Legacy fixture-only vocabulary (G01 foundation ports).
//!
//! These request/result shapes and ports predate P05 (`wind-model` owns the
//! canonical model protocol now) and have no production implementors or
//! callers. They survive only to keep the deterministic scripted fixtures
//! meaningful; P13 deletes them together with the last compatibility crate.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_domain::Capability;
use wind_kernel::RuntimeError;
use wind_model::domain::{ChatMessage, ContentBlock, ToolSchema};
use wind_tooling::domain::{CanonicalToolCall, ToolResult};

/// Model target of a scripted request.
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

/// Legacy model port implemented by [`crate::ScriptedModelGateway`] only.
pub trait ModelGateway: Send + Sync {
    fn complete(&self, request: ModelRequest) -> Result<ModelResult, RuntimeError>;
}

/// Legacy tool executor port implemented by [`crate::FakeToolExecutor`] only.
pub trait ToolExecutor: Send + Sync {
    fn execute(&self, call: CanonicalToolCall) -> Result<ToolResult, RuntimeError>;
}

/// Legacy advisory worker port implemented by [`crate::WorkerFixture`] only.
pub trait WorkerClient: Send + Sync {
    fn call(&self, method: &str, params: Value) -> Result<Value, RuntimeError>;
}
